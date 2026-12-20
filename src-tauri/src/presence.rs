//! Discord Rich Presence.
//!
//! Shows "using IdeaLauncher" while the launcher is open and, while a game
//! runs, the instance (modpack) being played, plus a button to download the
//! launcher. Every Discord failure (not installed, not running, closed later)
//! is silent: a worker thread keeps retrying in the background.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use discord_rich_presence::activity::{Activity, Assets, Button, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use idea_core::launcher::{InstanceProcessState, ProcessStatus};
use idea_core::paths::LauncherPaths;

/// Application ID from the Discord Developer Portal. Overridable at build time
/// or at run time with `IDEALAUNCHER_DISCORD_APP_ID`. Empty disables presence.
const DEFAULT_APP_ID: &str = "1584056453273231362";
const DOWNLOAD_URL: &str = "https://github.com/idealproduct/IdeaLauncher-Rust/releases";
/// Asset key of the logo uploaded under Rich Presence → Art Assets.
const LOGO_ASSET: &str = "logo";
const RETRY_INTERVAL: Duration = Duration::from_secs(15);

fn app_id() -> Option<String> {
    let id = std::env::var("IDEALAUNCHER_DISCORD_APP_ID")
        .ok()
        .or_else(|| option_env!("IDEALAUNCHER_DISCORD_APP_ID").map(String::from))
        .unwrap_or_else(|| DEFAULT_APP_ID.to_string());
    Some(id.trim().to_string()).filter(|id| !id.is_empty())
}

/// Discord rejects activity strings over 128 characters.
fn clip(text: &str) -> String {
    if text.chars().count() <= 128 {
        return text.to_string();
    }
    text.chars().take(127).chain(std::iter::once('…')).collect()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Clone)]
struct Playing {
    name: String,
    detail: String,
    /// Server joined on launch (server shortcut), if any.
    server: Option<String>,
    started_ms: i64,
}

enum Msg {
    Process(InstanceProcessState),
}

/// Handle given to the event sink; cheap to clone, never blocks.
#[derive(Clone)]
pub struct Presence {
    tx: Option<Sender<Msg>>,
}

impl Presence {
    pub fn start(paths: LauncherPaths) -> Self {
        let Some(id) = app_id() else {
            log::info!("Discord presence disabled: no application id");
            return Self { tx: None };
        };
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("discord-presence".into())
            .spawn(move || Worker::new(id, paths).run(rx));
        Self { tx: spawned.ok().map(|_| tx) }
    }

    pub fn on_process_state(&self, state: InstanceProcessState) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Msg::Process(state));
        }
    }
}

struct Worker {
    client: DiscordIpcClient,
    connected: bool,
    paths: LauncherPaths,
    launcher_started_ms: i64,
    /// Running instances by id, so the latest one is shown and exits fall back.
    playing: HashMap<String, Playing>,
    dirty: bool,
}

impl Worker {
    fn new(id: String, paths: LauncherPaths) -> Self {
        Self {
            client: DiscordIpcClient::new(&id),
            connected: false,
            paths,
            launcher_started_ms: now_ms(),
            playing: HashMap::new(),
            dirty: true,
        }
    }

    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            match rx.recv_timeout(RETRY_INTERVAL) {
                Ok(Msg::Process(state)) => self.apply(state),
                // Periodic refresh: reconnects after Discord starts or restarts.
                Err(RecvTimeoutError::Timeout) => self.dirty = true,
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self.dirty {
                self.push();
            }
        }
        if self.connected {
            let _ = self.client.close();
        }
    }

    fn apply(&mut self, state: InstanceProcessState) {
        match state.status {
            ProcessStatus::Starting | ProcessStatus::Running => {
                if !self.playing.contains_key(&state.instance_id) {
                    let (name, detail, server) = self.describe(&state.instance_id);
                    self.playing.insert(state.instance_id, Playing { name, detail, server, started_ms: now_ms() });
                    self.dirty = true;
                }
            }
            ProcessStatus::Stopping => {}
            ProcessStatus::Exited | ProcessStatus::Failed => {
                if self.playing.remove(&state.instance_id).is_some() {
                    self.dirty = true;
                }
            }
        }
    }

    /// Instance name, "Fabric 1.20.1"-style detail and the auto-joined server,
    /// read from instance.json.
    fn describe(&self, id: &str) -> (String, String, Option<String>) {
        let record = std::fs::read_to_string(self.paths.instances().join(id).join("instance.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        let field = |key: &str| {
            record.as_ref().and_then(|r| r.get(key)).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
        };
        let name = Some(field("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "Minecraft".into());
        let loader = match field("loader").as_str() {
            "forge" => "Forge",
            "fabric" => "Fabric",
            "neoforge" => "NeoForge",
            _ => "",
        };
        let version = Some(field("minecraftVersion")).filter(|v| !v.is_empty()).unwrap_or_else(|| field("version"));
        let detail = [loader, version.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
        let server = record
            .as_ref()
            .and_then(|r| r.get("server"))
            .filter(|s| s.get("autoJoin").and_then(|v| v.as_bool()).unwrap_or(true))
            .and_then(|s| s.get("address"))
            .and_then(|a| a.as_str())
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty());
        (name, detail, server)
    }

    fn push(&mut self) {
        if !self.connected {
            if self.client.connect().is_err() {
                return;
            }
            self.connected = true;
        }
        let current = self.playing.values().max_by_key(|p| p.started_ms).cloned();
        let (details, state, started) = match &current {
            Some(p) => {
                let game = if p.detail.is_empty() { "Minecraft".to_string() } else { format!("Minecraft {}", p.detail) };
                let state = match &p.server {
                    Some(server) => format!("在伺服器 {server} · {game}"),
                    None => game,
                };
                (format!("正在遊玩 {}", p.name), clip(&state), p.started_ms)
            }
            None => ("正在使用 IdeaLauncher".to_string(), "在啟動器中瀏覽".to_string(), self.launcher_started_ms),
        };
        let details = clip(&details);
        let activity = Activity::new()
            .details(&details)
            .state(&state)
            .timestamps(Timestamps::new().start(started))
            .assets(Assets::new().large_image(LOGO_ASSET).large_text("IdeaLauncher"))
            .buttons(vec![Button::new("下載 IdeaLauncher", DOWNLOAD_URL)]);
        if self.client.set_activity(activity).is_ok() {
            self.dirty = false;
        } else {
            // Discord was closed; reconnect on the next tick.
            let _ = self.client.close();
            self.connected = false;
            self.dirty = true;
        }
    }
}
