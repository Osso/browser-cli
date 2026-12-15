use super::{
    ChromeDisplay, WaylandSession, apply_wayland_session, chrome_display, chrome_launch_args,
    default_user_data_dir, discover_wayland_session_with, is_live_unix_socket, lock_holder_pid,
    profile_holder_pid, resolve_dbus_address_with, resolve_wayland_display,
    select_wayland_runtime_dir, wayland_socket_names,
};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

fn create_test_runtime_dir() -> PathBuf {
    let runtime_dir = std::env::temp_dir().join(format!(
        "browser-cli-wayland-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&runtime_dir).expect("create test runtime directory");
    runtime_dir
}

#[test]
fn native_chromium_uses_config_profile() {
    assert_eq!(
        default_user_data_dir(Path::new("/usr/bin/chromium")),
        Path::new("/home/osso/.config/chromium")
    );
}

#[test]
fn snap_chromium_uses_snap_profile() {
    assert_eq!(
        default_user_data_dir(Path::new("/snap/bin/chromium")),
        Path::new("/home/osso/snap/chromium/common/chromium")
    );
}

#[test]
fn chrome_launch_args_use_default_chromium_profile() {
    let args = chrome_launch_args(
        9222,
        ChromeDisplay::X11,
        default_user_data_dir(Path::new("/usr/bin/chromium")),
    );

    assert!(args.contains(&OsString::from("--remote-debugging-port=9222")));
    assert!(args.contains(&OsString::from(
        "--user-data-dir=/home/osso/.config/chromium"
    )));
    assert!(args.contains(&OsString::from("--no-first-run")));
    assert!(args.contains(&OsString::from("--no-default-browser-check")));
}

#[test]
fn chrome_launch_args_open_no_startup_tab() {
    let args = chrome_launch_args(9222, ChromeDisplay::X11, Path::new("/tmp/profile"));

    assert!(
        args.iter()
            .all(|arg| arg.to_string_lossy().starts_with("--")),
        "{args:?}"
    );
}

#[test]
fn lock_target_yields_the_holder_pid() {
    assert_eq!(lock_holder_pid("aso-4242"), Some(4242));
    assert_eq!(lock_holder_pid("my-host-name-77"), Some(77));
    assert_eq!(lock_holder_pid("linked"), None);
    assert_eq!(lock_holder_pid("aso-"), None);
}

#[test]
fn stale_lock_from_a_dead_process_is_not_a_holder() {
    let profile = create_test_runtime_dir();
    symlink("aso-2147483647", profile.join("SingletonLock")).unwrap();

    assert_eq!(profile_holder_pid(&profile), None);
    std::fs::remove_dir_all(profile).expect("remove test runtime directory");
}

#[test]
fn chrome_launch_args_use_explicit_profile() {
    let args = chrome_launch_args(9222, ChromeDisplay::X11, Path::new("/tmp/custom-profile"));

    assert!(args.contains(&OsString::from("--user-data-dir=/tmp/custom-profile")));
    assert!(!args.contains(&OsString::from(
        "--user-data-dir=/home/osso/.config/chromium"
    )));
}

#[test]
fn chrome_launch_args_preserve_non_utf8_profile_path() {
    let path = PathBuf::from(OsString::from_vec(b"/tmp/profile-\xff".to_vec()));

    let args = chrome_launch_args(9222, ChromeDisplay::X11, &path);
    let profile_arg = args
        .iter()
        .find(|arg| arg.as_os_str().as_bytes().starts_with(b"--user-data-dir="))
        .expect("profile argument");

    assert_eq!(
        profile_arg.as_os_str().as_bytes(),
        b"--user-data-dir=/tmp/profile-\xff"
    );
}

#[test]
fn chrome_launch_args_use_native_wayland_when_available() {
    let args = chrome_launch_args(9222, ChromeDisplay::Wayland, Path::new("/tmp/profile"));

    assert!(args.contains(&OsString::from("--ozone-platform=wayland")));
}

#[test]
fn chrome_launch_args_preserve_x11_without_wayland() {
    let args = chrome_launch_args(9222, ChromeDisplay::X11, Path::new("/tmp/profile"));

    assert!(!args.iter().any(|arg| {
        let arg = arg.to_string_lossy();
        arg.starts_with("--ozone-platform=") || arg.starts_with("--headless")
    }));
}

#[test]
fn chrome_launch_args_run_headless_without_a_display() {
    let args = chrome_launch_args(9222, ChromeDisplay::Headless, Path::new("/tmp/profile"));

    assert!(args.contains(&OsString::from("--headless=new")));
}

#[test]
fn the_display_follows_wayland_then_x11_then_none() {
    assert_eq!(chrome_display(true, Some(":0")), ChromeDisplay::Wayland);
    assert_eq!(chrome_display(false, Some(":0")), ChromeDisplay::X11);
    assert_eq!(chrome_display(false, Some("")), ChromeDisplay::Headless);
    assert_eq!(chrome_display(false, None), ChromeDisplay::Headless);
}

#[test]
fn configured_runtime_directory_wins_over_user_fallback() {
    let runtime_dir = select_wayland_runtime_dir(Some("/custom/runtime".into()), Some(1000));

    assert_eq!(runtime_dir.as_deref(), Some(Path::new("/custom/runtime")));
}

#[test]
fn missing_runtime_directory_uses_effective_user_directory() {
    let runtime_dir = select_wayland_runtime_dir(None, Some(1000));

    assert_eq!(runtime_dir.as_deref(), Some(Path::new("/run/user/1000")));
}

#[test]
fn wayland_session_is_added_to_chromium_environment() {
    let mut command = Command::new("chromium");
    let session = WaylandSession {
        runtime_dir: PathBuf::from("/run/user/1000"),
        display: "wayland-1".to_string(),
        dbus_address: Some("unix:path=/run/user/1000/bus".into()),
    };

    apply_wayland_session(&mut command, Some(&session));
    let environment = command
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.map(ToOwned::to_owned)))
        .collect::<Vec<_>>();

    assert!(environment.contains(&("XDG_RUNTIME_DIR".into(), Some("/run/user/1000".into()))));
    assert!(environment.contains(&("WAYLAND_DISPLAY".into(), Some("wayland-1".into()))));
    assert!(environment.contains(&(
        "DBUS_SESSION_BUS_ADDRESS".into(),
        Some("unix:path=/run/user/1000/bus".into())
    )));
}

#[test]
fn explicit_dbus_address_wins_over_runtime_discovery() {
    let address = resolve_dbus_address_with(
        Some("unix:path=/custom/bus".into()),
        Path::new("/run/user/1000"),
        |_| false,
    );

    assert_eq!(address, Some("unix:path=/custom/bus".into()));
}

#[test]
fn empty_dbus_address_uses_live_canonical_runtime_bus() {
    let address =
        resolve_dbus_address_with(Some(OsString::new()), Path::new("/run/user/1000"), |path| {
            path == Path::new("/run/user/1000/bus")
        });

    assert_eq!(address, Some("unix:path=/run/user/1000/bus".into()));
}

#[test]
fn dbus_discovery_rejects_noncanonical_runtime_path() {
    let address = resolve_dbus_address_with(None, Path::new("/tmp/runtime-1000"), |_| true);

    assert_eq!(address, None);
}

#[test]
fn dbus_discovery_rejects_missing_or_stale_bus() {
    let address = resolve_dbus_address_with(None, Path::new("/run/user/1000"), |_| false);

    assert_eq!(address, None);
}

#[test]
fn live_unix_socket_validation_rejects_regular_file_and_stale_socket() {
    let runtime_dir = create_test_runtime_dir();
    let regular_file = runtime_dir.join("regular");
    std::fs::write(&regular_file, "not a socket").expect("write regular file");
    assert!(!is_live_unix_socket(&regular_file));

    let socket = runtime_dir.join("bus");
    let listener = UnixListener::bind(&socket).expect("bind live socket");
    assert!(is_live_unix_socket(&socket));
    drop(listener);
    assert!(!is_live_unix_socket(&socket));
    std::fs::remove_dir_all(runtime_dir).expect("remove test runtime directory");
}

#[test]
fn explicit_wayland_display_wins_over_runtime_discovery() {
    let display = resolve_wayland_display(Some("wayland-9"), None, ["wayland-1", "wayland-1.lock"]);

    assert_eq!(display.as_deref(), Some("wayland-9"));
}

#[test]
fn x11_display_disables_wayland_socket_discovery() {
    let runtime_dir = create_test_runtime_dir();
    let unrelated_listener =
        UnixListener::bind(runtime_dir.join("pipewire-0")).expect("bind unrelated socket");
    unrelated_listener
        .set_nonblocking(true)
        .expect("make unrelated socket nonblocking");

    let session = discover_wayland_session_with(None, Some(":0"), || Some(runtime_dir.clone()));

    assert_eq!(session, None);
    let accept_error = unrelated_listener
        .accept()
        .expect_err("X11 selection must not connect to runtime sockets");
    assert_eq!(accept_error.kind(), std::io::ErrorKind::WouldBlock);
    drop(unrelated_listener);
    std::fs::remove_dir_all(runtime_dir).expect("remove test runtime directory");
}

#[test]
fn missing_desktop_environment_uses_wayland_runtime_socket() {
    let display =
        resolve_wayland_display(None, None, ["wayland-1.lock", "pipewire-0", "wayland-1"]);

    assert_eq!(display.as_deref(), Some("wayland-1"));
}

#[test]
fn runtime_discovery_ignores_non_socket_names() {
    let display = resolve_wayland_display(None, None, ["wayland-1.lock", "niri.wayland-1.sock"]);

    assert_eq!(display, None);
}

#[test]
fn runtime_discovery_ignores_stale_wayland_sockets() {
    let runtime_dir = create_test_runtime_dir();
    let stale_path = runtime_dir.join("wayland-0");
    let stale_listener = UnixListener::bind(&stale_path).expect("bind stale socket");
    drop(stale_listener);
    let live_listener =
        UnixListener::bind(runtime_dir.join("wayland-1")).expect("bind live socket");
    let unrelated_listener =
        UnixListener::bind(runtime_dir.join("pipewire-0")).expect("bind unrelated socket");
    unrelated_listener
        .set_nonblocking(true)
        .expect("make unrelated socket nonblocking");

    let names = wayland_socket_names(&runtime_dir);

    assert_eq!(names, vec!["wayland-1"]);
    let accept_error = unrelated_listener
        .accept()
        .expect_err("discovery must not connect to unrelated sockets");
    assert_eq!(accept_error.kind(), std::io::ErrorKind::WouldBlock);
    drop(live_listener);
    drop(unrelated_listener);
    std::fs::remove_dir_all(runtime_dir).expect("remove test runtime directory");
}
