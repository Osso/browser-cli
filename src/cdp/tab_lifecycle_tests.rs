use super::{
    BrowserConfig, TargetJson, create_background_tab, open_session_url, open_url_with,
    select_target, start_page_ids,
};
use crate::fake_cdp::FakeChrome;
use crate::tab_target::{SessionStore, TabSelector};

fn config(port: u16) -> BrowserConfig {
    BrowserConfig {
        port,
        user_data_dir: None,
        tab: None,
    }
}

fn session_config(port: u16, session: &str) -> BrowserConfig {
    BrowserConfig {
        tab: Some(TabSelector::Session(session.to_string())),
        ..config(port)
    }
}

/// A session store in its own temporary directory, removed on drop.
struct TempStore(SessionStore, std::path::PathBuf);

impl std::ops::Deref for TempStore {
    type Target = SessionStore;
    fn deref(&self) -> &SessionStore {
        &self.0
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn temp_store() -> TempStore {
    let dir = std::env::temp_dir().join(format!(
        "browser-cli-lifecycle-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    TempStore(SessionStore::new(dir.clone()), dir)
}

fn methods(chrome: &FakeChrome) -> Vec<String> {
    chrome
        .calls()
        .into_iter()
        .map(|(connection, method, _)| format!("{connection} {method}"))
        .collect()
}

fn targets(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(id, url)| (id.to_string(), url.to_string()))
        .collect()
}

#[tokio::test]
async fn open_creates_the_missing_session_tab_directly_at_the_url() {
    let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
    let store = temp_store();

    open_url_with(
        &session_config(chrome.port, "k"),
        &store,
        "https://a.example/",
    )
    .await
    .unwrap();

    let (_, _, create) = &chrome.calls()[0];
    assert_eq!(create["url"], "https://a.example/");
    assert_eq!(create["background"], true);
    assert_eq!(methods(&chrome), ["browser Target.createTarget"]);
    assert_eq!(
        chrome.open_targets(),
        targets(&[
            ("USER", "https://user.example/"),
            ("CREATED1", "https://a.example/")
        ])
    );
    assert_eq!(
        store.bound_target("k").unwrap().as_deref(),
        Some("CREATED1")
    );
}

#[tokio::test]
async fn open_replaces_a_stale_session_tab_directly_at_the_url() {
    let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
    let store = temp_store();
    store.bind("k", "CLOSED").unwrap();

    open_url_with(
        &session_config(chrome.port, "k"),
        &store,
        "https://a.example/",
    )
    .await
    .unwrap();

    assert_eq!(methods(&chrome), ["browser Target.createTarget"]);
    assert_eq!(chrome.open_targets()[1].1, "https://a.example/");
    assert_eq!(
        store.bound_target("k").unwrap().as_deref(),
        Some("CREATED1")
    );
}

#[tokio::test]
async fn open_navigates_the_live_session_tab_without_creating_one() {
    let chrome = FakeChrome::start(&[
        ("USER", "https://user.example/"),
        ("MINE", "https://old.example/"),
    ])
    .await;
    let store = temp_store();
    store.bind("k", "MINE").unwrap();

    open_url_with(
        &session_config(chrome.port, "k"),
        &store,
        "https://a.example/",
    )
    .await
    .unwrap();

    assert_eq!(methods(&chrome), ["MINE Page.navigate"]);
    assert_eq!(
        chrome.open_targets(),
        targets(&[
            ("USER", "https://user.example/"),
            ("MINE", "https://a.example/")
        ])
    );
}

#[test]
fn start_pages_are_only_new_tab_and_blank_pages() {
    let page = |id: &str, url: &str| TargetJson {
        id: id.to_string(),
        title: String::new(),
        url: url.to_string(),
        r#type: "page".to_string(),
        web_socket_debugger_url: None,
        opener: None,
    };
    let launch_tabs = [
        page("NTP", "chrome://newtab/"),
        page("RESTORED", "https://mail.example/"),
        page("GOOGLE_NTP", "chrome://new-tab-page/"),
        page("SETTINGS", "chrome://settings/"),
    ];

    assert_eq!(start_page_ids(&launch_tabs), ["NTP", "GOOGLE_NTP"]);
}

#[tokio::test]
async fn open_after_launch_closes_the_start_page_after_the_session_tab_exists() {
    let chrome = FakeChrome::start(&[
        ("NTP", "chrome://newtab/"),
        ("RESTORED", "https://mail.example/"),
    ])
    .await;
    let store = temp_store();

    open_session_url(
        &session_config(chrome.port, "k"),
        &store,
        "k",
        "https://a.example/",
        &["NTP".to_string()],
    )
    .await
    .unwrap();

    assert_eq!(
        methods(&chrome),
        ["browser Target.createTarget", "browser Target.closeTarget"]
    );
    assert_eq!(chrome.calls()[1].2["targetId"], "NTP");
    assert_eq!(
        chrome.open_targets(),
        targets(&[
            ("RESTORED", "https://mail.example/"),
            ("CREATED1", "https://a.example/")
        ])
    );
}

#[tokio::test]
async fn page_command_on_a_session_without_a_live_tab_fails_and_creates_nothing() {
    let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
    let unbound = temp_store();
    let stale = temp_store();
    stale.bind("k", "CLOSED").unwrap();

    for store in [&unbound, &stale] {
        let error = select_target(&session_config(chrome.port, "k"), store)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "session 'k' has no tab; run 'open <url>' first"
        );
    }

    assert_eq!(methods(&chrome), Vec::<String>::new());
    assert_eq!(
        chrome.open_targets(),
        targets(&[("USER", "https://user.example/")])
    );
    assert_eq!(unbound.bound_target("k").unwrap(), None);
}

#[tokio::test]
async fn background_tab_that_never_appears_is_closed_not_leaked() {
    let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
    chrome.stop_listing_created_targets();

    let error = create_background_tab(&config(chrome.port), "https://a.example/")
        .await
        .unwrap_err();

    assert!(
        format!("{error:#}").contains("CREATED1 did not appear"),
        "{error:#}"
    );
    assert_eq!(
        chrome.open_targets(),
        [("USER".to_string(), "https://user.example/".to_string())]
    );
}
