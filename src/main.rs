mod broker;
mod capabilities;
mod cdp;
mod commands;
mod controls;
mod failures;
#[cfg(test)]
mod fake_cdp;
mod find;
mod runtime;
mod screenshot;
mod secret_file;
mod shared;
mod snapshot;
#[cfg(test)]
mod snapshot_tests;
mod tab_target;
mod wait;
mod wpe;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

const DEFAULT_CDP_PORT: u16 = 9222;

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum BrowserKind {
    #[default]
    Browser,
    Chromium,
    Wpe,
    Agent,
}

#[derive(Parser)]
#[command(name = "browser-cli")]
#[command(about = "Browser automation via Chromium CDP, WPE WebDriver, or a browser daemon")]
struct Cli {
    /// Browser automation backend. Precedence: --browser,
    /// $BROWSER_CLI_BROWSER, ~/.config/environment.d/70-browser-cli.conf,
    /// then the compiled default `browser`.
    #[arg(long, value_enum)]
    browser: Option<BrowserKind>,

    /// Local browser driver port (CDP for Chromium; required for WPE)
    #[arg(long)]
    port: Option<u16>,

    /// Output as JSON
    #[arg(long)]
    json: bool,

    /// Chromium user data directory used when auto-starting the browser
    #[arg(long)]
    user_data_dir: Option<PathBuf>,

    /// Act on this tab (CDP target ID). Defaults to $BROWSER_CLI_TAB.
    #[arg(long, global = true)]
    tab: Option<String>,

    /// Act on this session's dedicated background tab, created by `open`. Defaults to $BROWSER_CLI_SESSION.
    #[arg(long, global = true)]
    session: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct EnpassArgs {
    /// Exact serialized HTTPS origin (HTTP localhost is also supported)
    #[arg(long, allow_hyphen_values = true)]
    origin: String,
    /// Exact saved account username
    #[arg(long, allow_hyphen_values = true)]
    username: String,
    /// Enpass item UUID (lowercase, with hyphens) to select one of several matching logins
    #[arg(long, value_name = "UUID", allow_hyphen_values = true)]
    item: Option<String>,
}

#[derive(Args)]
struct BrokerArgs {
    /// Explicit Secrets Broker scope
    #[arg(long)]
    scope: Option<String>,

    /// Resolve the broker scope from the active tab's exact HTTPS hostname
    #[arg(long)]
    current_origin: bool,

    /// Override the hostname-to-scope mapping file
    #[arg(long)]
    scope_config: Option<PathBuf>,

    #[arg(long, default_value = "/run/secrets-broker/broker.sock")]
    socket: PathBuf,
}

#[derive(Subcommand)]
enum Command {
    /// List the selected backend's operations, without selecting or creating a tab
    Capabilities,
    /// Enable the public web_next layout preference on GlobalComix (WPE only)
    GlobalcomixWebNext,
    /// Request approval to unlock a Secrets Broker scope
    BrokerUnlock {
        #[command(flatten)]
        broker: BrokerArgs,
    },
    /// Fill approved credentials through Secrets Broker
    BrokerFill {
        #[command(flatten)]
        broker: BrokerArgs,
    },
    /// Request approved Enpass login fill in a selected browser-daemon tab
    EnpassFill {
        #[command(flatten)]
        login: EnpassArgs,
    },
    /// Request the Enpass one-time code for the second sign-in step in a selected browser-daemon tab
    EnpassSecondStep {
        #[command(flatten)]
        login: EnpassArgs,
    },
    /// Show or answer the JavaScript dialog of this session's own Agent tab (browser/agent only)
    Dialog {
        #[command(subcommand)]
        action: Option<DialogCommand>,
    },
    /// List files downloaded by the selected tab (browser/agent only)
    Downloads(shared::DownloadsArgs),
    /// Navigate to a URL
    #[command(visible_alias = "goto", visible_alias = "navigate")]
    Open { url: String },
    /// Go back in history
    Back,
    /// Go forward in history
    Forward,
    /// Reload current page
    Reload,
    /// Close browser/tab
    #[command(visible_alias = "quit", visible_alias = "exit")]
    Close,
    /// Click a unique CSS, role/name or reference target
    Click {
        selector: String,
        /// Skip the human-like pointer movement
        #[arg(long)]
        direct: bool,
    },
    /// Select one enabled option by exact value
    Select {
        selector: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Check a checkbox unless it is already checked
    Check {
        selector: String,
        /// Skip the human-like pointer movement
        #[arg(long)]
        direct: bool,
    },
    /// Clear a checkbox unless it is already clear
    Uncheck {
        selector: String,
        /// Skip the human-like pointer movement
        #[arg(long)]
        direct: bool,
    },
    /// Move the pointer to a control
    Hover {
        selector: String,
        /// Skip the human-like pointer movement
        #[arg(long)]
        direct: bool,
    },
    /// Scroll the viewport in CSS pixels
    Scroll {
        #[arg(value_enum)]
        direction: Direction,
        #[arg(value_parser = clap::value_parser!(i32).range(1..))]
        pixels: i32,
    },
    /// Type text into an element
    Type {
        selector: String,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Clear and fill an element. Chromium also accepts a file input path.
    Fill {
        selector: String,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Attach files to a file input by path
    Attach {
        selector: String,
        #[arg(required = true)]
        files: Vec<String>,
    },
    /// Press a key. On browser/agent also a combination such as Control+a or Shift+Tab
    #[command(visible_alias = "key")]
    Press { key: String },
    /// Capture the viewport, an element, or an annotated view (default JPEG quality 15)
    Screenshot(screenshot::ScreenshotArgs),
    /// Evaluate JavaScript. With --browser browser, globals do not persist between calls and eval does not await Promises
    Eval { script: String },
    /// Get page information
    Get {
        #[command(subcommand)]
        what: GetCommand,
    },
    /// Save the value or text of one element to a new private file, without printing it
    SaveSecret {
        /// Unique CSS, role/name or reference target; password inputs are refused
        target: String,
        /// New file, created with mode 600; an existing path is refused
        #[arg(long)]
        output: PathBuf,
    },
    /// Manage tabs
    Tabs {
        #[command(subcommand)]
        action: TabsCommand,
    },
    /// Wait for one condition or delay (WPE: selector or milliseconds only)
    Wait(wait::WaitArgs),
    /// Rank matching controls through proxy/explore (key in secrets-broker)
    Find {
        #[arg(value_parser=clap::builder::NonEmptyStringValueParser::new())]
        query: String,
    },
    /// Get a page tree, or actionable controls with -ic
    Snapshot(SnapshotArgs),
    /// List HTTP and transport failures for the selected document
    FailedRequests {
        /// Chromium only: monitor new requests for this long (default 1500 ms)
        #[arg(long)]
        wait_ms: Option<u64>,
    },
    /// Inspect Runtime console and exception events
    Runtime {
        #[command(subcommand)]
        action: RuntimeCommand,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn offsets(self, pixels: i32) -> (i32, i32) {
        match self {
            Self::Up => (0, -pixels),
            Self::Down => (0, pixels),
            Self::Left => (-pixels, 0),
            Self::Right => (pixels, 0),
        }
    }
}

#[derive(Args)]
struct SnapshotArgs {
    /// Only include interactive elements
    #[arg(short, long)]
    interactive: bool,
    /// Remove structural elements without meaningful content
    #[arg(short, long)]
    compact: bool,
    /// Limit -ic to one CSS selector or reference
    #[arg(long, requires_all = ["interactive", "compact"], conflicts_with_all = ["react","depth","filter","full","mini"])]
    scope: Option<String>,
    /// Print changes since the last -ic snapshot in this document and scope
    #[arg(long, requires_all = ["interactive", "compact"], conflicts_with_all = ["react","depth","filter","full","mini"])]
    diff: bool,
    /// Use React fiber tree instead of ARIA tree
    #[arg(short, long)]
    react: bool,
    /// Maximum tree depth
    #[arg(short, long)]
    depth: Option<usize>,
    /// Filter by component/element name (substring or glob with *)
    #[arg(short, long)]
    filter: Option<String>,
    /// Dump full DOM tree (all elements, not just accessible/React)
    #[arg(long)]
    full: bool,
    /// Minimized DOM tree (collapses wrapper chains)
    #[arg(long)]
    mini: bool,
}

impl SnapshotArgs {
    fn actionable(&self) -> bool {
        self.interactive
            && self.compact
            && !self.react
            && self.depth.is_none()
            && self.filter.is_none()
            && !self.full
            && !self.mini
    }
}

#[derive(Subcommand)]
pub enum RuntimeCommand {
    /// Read current-document console messages (Chromium: collect live events)
    Console(RuntimeOptions),
    /// Read current-document exceptions (Chromium: collect live events)
    Exceptions(RuntimeOptions),
}

#[derive(Args)]
pub struct RuntimeOptions {
    /// Chromium only: reload the page before collecting events
    #[arg(long)]
    reload: bool,
    /// Chromium only: milliseconds to collect events (default 1500)
    #[arg(long)]
    wait_ms: Option<u64>,
}

impl RuntimeCommand {
    fn parts(&self) -> (&'static str, &RuntimeOptions) {
        match self {
            Self::Console(options) => ("console", options),
            Self::Exceptions(options) => ("exceptions", options),
        }
    }
}

#[derive(Subcommand)]
pub enum GetCommand {
    /// Get page title
    Title,
    /// Get current URL
    Url,
    /// Get element text
    Text { selector: Option<String> },
    /// Get element HTML
    Html { selector: String },
    /// Get input value
    Value { selector: String },
    /// Get element attribute
    Attr { selector: String, name: String },
    /// Count matching elements
    Count { selector: String },
}

#[derive(Subcommand)]
pub enum DialogCommand {
    /// Show the open dialog or report that none is open (the default)
    Show,
    /// Press OK; a prompt returns its default text
    Accept { id: String },
    /// Press Cancel
    Dismiss { id: String },
    /// Answer a prompt with this text, which may be empty
    Answer {
        id: String,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
}

#[derive(Subcommand)]
pub enum TabsCommand {
    /// List open tabs
    List,
    /// Open a background tab; with --session it becomes the session's tab
    New { url: Option<String> },
    /// Close the selected tab
    Close,
    /// Bind the --session to the tab with this ID from `tabs list` (does not activate it)
    Switch { id: String },
}

fn scope_config_path(broker_args: &BrokerArgs) -> Result<PathBuf> {
    broker_args
        .scope_config
        .clone()
        .map(Ok)
        .unwrap_or_else(broker::default_scope_config_path)
}

fn explicit_broker_scope(broker_args: &BrokerArgs) -> Result<String> {
    if broker_args.scope_config.is_some() {
        bail!("--scope-config requires --current-origin");
    }
    broker_args
        .scope
        .clone()
        .filter(|scope| !scope.trim().is_empty())
        .context("either --scope or --current-origin is required")
}

async fn mapped_broker_scope(
    browser: &cdp::BrowserConfig,
    broker_args: &BrokerArgs,
) -> Result<(String, cdp::TargetJson)> {
    let target = cdp::selected_target(browser).await?;
    let scope = broker::read_mapped_scope_for_url(
        &scope_config_path(broker_args)?,
        &target.url,
        broker_args.scope.as_deref(),
    )?;
    Ok((scope, target))
}

async fn unlock_broker_scope(
    browser: &cdp::BrowserConfig,
    broker_args: &BrokerArgs,
) -> Result<String> {
    if broker_args.current_origin {
        return Ok(mapped_broker_scope(browser, broker_args).await?.0);
    }
    explicit_broker_scope(broker_args)
}

async fn run_broker_unlock(browser: &cdp::BrowserConfig, broker_args: BrokerArgs) -> Result<()> {
    let scope = unlock_broker_scope(browser, &broker_args).await?;
    unlock_scope(&broker_args, &scope)
}

fn unlock_scope(broker_args: &BrokerArgs, scope: &str) -> Result<()> {
    let scopes = broker::unlock(&broker_args.socket, scope)?;
    println!("Unlocked {}", scopes.join(", "));
    Ok(())
}

async fn run_broker_fill(browser: &cdp::BrowserConfig, broker_args: BrokerArgs) -> Result<()> {
    let (scope, target_id) = if broker_args.current_origin {
        let (scope, target) = mapped_broker_scope(browser, &broker_args).await?;
        (scope, target.id)
    } else {
        (
            explicit_broker_scope(&broker_args)?,
            cdp::selected_target(browser).await?.id,
        )
    };
    fill_target(&broker_args, &scope, &target_id)
}

fn fill_target(broker_args: &BrokerArgs, scope: &str, target_id: &str) -> Result<()> {
    let filled = broker::fill(&broker_args.socket, scope, target_id)?;
    println!("Filled {filled} credential fields");
    Ok(())
}

fn daemon_backend(browser: BrowserKind) -> Option<shared::SharedBackend> {
    match browser {
        BrowserKind::Browser => Some(shared::SharedBackend::Browser),
        BrowserKind::Agent => Some(shared::SharedBackend::Agent),
        BrowserKind::Chromium | BrowserKind::Wpe => None,
    }
}

/// Explicit flags replace the environment pair, so `--tab` works inside an agent session.
fn selected_tab(
    tab: Option<String>,
    session: Option<String>,
) -> Result<Option<tab_target::TabSelector>> {
    if tab.is_some() || session.is_some() {
        return tab_target::tab_selector(tab, session);
    }
    tab_target::tab_selector(
        std::env::var("BROWSER_CLI_TAB").ok(),
        std::env::var("BROWSER_CLI_SESSION").ok(),
    )
}

fn read_browser_default() -> Result<BrowserKind> {
    match std::env::var("BROWSER_CLI_BROWSER") {
        Ok(value) => BrowserKind::from_str(&value, false)
            .map_err(|error| anyhow::anyhow!("BROWSER_CLI_BROWSER: {error}")),
        Err(std::env::VarError::NotPresent) => read_browser_config(),
        Err(error) => Err(error).context("Cannot read BROWSER_CLI_BROWSER"),
    }
}

fn read_browser_config() -> Result<BrowserKind> {
    let home = std::env::home_dir().context("Cannot locate home directory for browser default")?;
    let path = home.join(".config/environment.d/70-browser-cli.conf");
    let config = match std::fs::read_to_string(&path) {
        Ok(config) => config,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BrowserKind::default());
        }
        Err(error) => return Err(error).with_context(|| format!("Cannot read {}", path.display())),
    };
    config
        .trim()
        .strip_prefix("BROWSER_CLI_BROWSER=")
        .and_then(|value| BrowserKind::from_str(value, false).ok())
        .with_context(|| {
            format!(
                "Expected BROWSER_CLI_BROWSER=<backend> in {}",
                path.display()
            )
        })
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let backend = match cli.browser {
        Some(backend) => backend,
        None => read_browser_default()?,
    };
    if matches!(cli.command, Command::Capabilities) {
        return capabilities::print(backend, cli.json).await;
    }
    if let Some(name) = enpass_command(&cli.command)
        && !matches!(backend, BrowserKind::Browser)
    {
        bail!("{name} requires --browser browser");
    }
    if let Some(name) = daemon_only_command(&cli.command)
        && daemon_backend(backend).is_none()
    {
        bail!("{name} requires --browser browser or --browser agent");
    }
    dispatch(cli, backend).await
}

fn enpass_command(command: &Command) -> Option<&'static str> {
    match command {
        Command::EnpassFill { .. } => Some("enpass-fill"),
        Command::EnpassSecondStep { .. } => Some("enpass-second-step"),
        _ => None,
    }
}

fn daemon_only_command(command: &Command) -> Option<&'static str> {
    match command {
        Command::Dialog { .. } => Some("dialog"),
        Command::Downloads(_) => Some("downloads"),
        _ => None,
    }
}

async fn dispatch(cli: Cli, backend: BrowserKind) -> Result<()> {
    if matches!(backend, BrowserKind::Wpe) {
        let session = cli
            .session
            .or_else(|| std::env::var("BROWSER_CLI_SESSION").ok());
        let port = cli.port.context("--port is required for --browser wpe")?;
        return wpe::run(cli.command, port, session, cli.tab, cli.json).await;
    }
    if matches!(cli.command, Command::GlobalcomixWebNext) {
        bail!("globalcomix-web-next requires --browser wpe");
    }
    if let Some(backend) = daemon_backend(backend) {
        let (tab, session) = match selected_tab(cli.tab, cli.session)? {
            Some(tab_target::TabSelector::Tab(tab)) => (Some(tab), None),
            Some(tab_target::TabSelector::Session(session)) => (None, Some(session)),
            None => (None, None),
        };
        return shared::run(backend, cli.command, tab, session, cli.json).await;
    }
    let browser = cdp::BrowserConfig {
        port: cli.port.unwrap_or(DEFAULT_CDP_PORT),
        user_data_dir: cli.user_data_dir,
        tab: selected_tab(cli.tab, cli.session)?,
    };
    run_chromium_command(cli.command, &browser, cli.json).await
}

async fn run_chromium_command(
    command: Command,
    browser: &cdp::BrowserConfig,
    json: bool,
) -> Result<()> {
    match command {
        Command::BrokerUnlock { broker } => run_broker_unlock(browser, broker).await,
        Command::BrokerFill { broker } => run_broker_fill(browser, broker).await,
        command => run_chromium_page_command(command, browser, json).await,
    }
}

async fn run_chromium_page_command(
    command: Command,
    browser: &cdp::BrowserConfig,
    json: bool,
) -> Result<()> {
    match command {
        Command::Tabs { action } => commands::cmd_tabs(browser, &action, json).await,
        Command::Snapshot(args) if args.actionable() => {
            let mut cdp = cdp::connect_selected(browser).await?;
            let rows = controls::snapshot(&mut cdp, args.scope.as_deref(), args.diff).await?;
            controls::print(&rows, json)
        }
        Command::Snapshot(args) => commands::cmd_snapshot(browser, args.into()).await,
        Command::Find { query } => {
            let mut cdp = cdp::connect_selected(browser).await?;
            let rows = controls::rows(&mut cdp).await?;
            controls::find(&query, rows, json).await
        }
        Command::Runtime { action } => runtime::cmd_runtime(browser, &action, json).await,
        Command::FailedRequests { wait_ms } => {
            failures::capture(browser, wait_ms.unwrap_or(1500), json).await
        }
        command => run_basic_page_command(command, browser, json).await,
    }
}

async fn run_basic_page_command(
    command: Command,
    browser: &cdp::BrowserConfig,
    json: bool,
) -> Result<()> {
    match command {
        Command::Open { url } => commands::cmd_open(browser, url, json).await,
        Command::Back => commands::cmd_simple_page(browser, "Page.goBack", "Back").await,
        Command::Forward => commands::cmd_simple_page(browser, "Page.goForward", "Forward").await,
        Command::Reload => commands::cmd_simple_page(browser, "Page.reload", "Reloaded").await,
        Command::Close => commands::cmd_simple_page(browser, "Page.close", "Closed").await,
        Command::Screenshot(args) => screenshot::capture_chromium(browser, args).await,
        Command::Eval { script } => commands::cmd_eval(browser, &script, json).await,
        Command::Get { what } => commands::cmd_get(browser, &what, json).await,
        Command::SaveSecret { target, output } => {
            secret_file::save_from_chromium(browser, &target, &output).await
        }
        Command::Wait(args) => commands::cmd_wait(browser, args).await,
        Command::EnpassFill { .. } | Command::EnpassSecondStep { .. } => {
            bail!("Enpass commands require --browser browser")
        }
        Command::BrokerUnlock { .. } | Command::BrokerFill { .. } => {
            bail!("Broker commands must use the Chromium command dispatcher")
        }
        command => run_interaction(command, browser).await,
    }
}

async fn run_interaction(command: Command, browser: &cdp::BrowserConfig) -> Result<()> {
    match command {
        Command::Click { selector, direct } => {
            commands::cmd_pointer(browser, &selector, "click", direct).await
        }
        Command::Hover { selector, direct } => {
            commands::cmd_pointer(browser, &selector, "hover", direct).await
        }
        Command::Check { selector, direct } => {
            commands::cmd_pointer(browser, &selector, "check", direct).await
        }
        Command::Uncheck { selector, direct } => {
            commands::cmd_pointer(browser, &selector, "uncheck", direct).await
        }
        Command::Select { selector, value } => {
            commands::cmd_select(browser, &selector, &value).await
        }
        Command::Scroll { direction, pixels } => {
            commands::cmd_scroll(browser, direction.offsets(pixels)).await
        }
        Command::Type { selector, text } => commands::cmd_type(browser, &selector, &text).await,
        Command::Fill { selector, text } => commands::cmd_fill(browser, &selector, &text).await,
        Command::Attach { selector, files } => {
            commands::cmd_attach(browser, &selector, &files).await
        }
        Command::Press { key } => commands::cmd_press(browser, &key).await,
        _ => bail!("This command must use the Chromium page dispatcher"),
    }
}
