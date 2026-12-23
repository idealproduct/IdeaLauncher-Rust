//! Play time per instance, kept in the data folder and never sent anywhere.
//!
//! A running game is written to `playtime-active.json` as soon as it starts
//! and refreshed twice a minute, so little is lost when the launcher or the
//! computer goes down. At the next start the launcher picks the entry up:
//! - The game is still running: it is watched until it closes.
//! - It has closed meanwhile: the last change of its log file tells when.

use crate::launcher::{InstanceProcessState, ProcessStatus};
use crate::paths::LauncherPaths;
use anyhow::{Context, Result};
use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TICK: Duration = Duration::from_secs(30);
/// Longer pauses between ticks mean that the computer was asleep.
const SLEEP_GAP: i64 = 5 * 60 * 1000;
/// Failed starts are not play time.
const SHORTEST: i64 = 10 * 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub instance_id: String,
    /// Kept so that deleted instances still have a name.
    pub name: String,
    pub start: i64,
    pub end: i64,
    /// Milliseconds, without time the computer was asleep.
    pub played: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    #[serde(flatten)]
    session: Session,
    pid: u32,
    /// Tells the game apart from a later process with the same pid.
    #[serde(default)]
    process_start: Option<u64>,
    /// Started by an earlier run of the launcher, so nobody reports its exit.
    #[serde(skip)]
    orphan: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancePlaytime {
    pub instance_id: String,
    pub name: String,
    pub played: i64,
    pub sessions: usize,
    pub last_played: i64,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DayPlaytime {
    /// Local date, `YYYY-MM-DD`.
    pub date: String,
    pub played: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaytimeStats {
    pub total: i64,
    pub sessions: usize,
    /// First recorded session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// Most played first.
    pub instances: Vec<InstancePlaytime>,
    /// The last 30 days, oldest first, without gaps.
    pub days: Vec<DayPlaytime>,
}

#[derive(Default)]
struct State {
    active: HashMap<String, Active>,
    ticking: bool,
}

#[derive(Clone)]
pub struct Playtime {
    paths: LauncherPaths,
    state: Arc<Mutex<State>>,
    process_start: fn(u32) -> Option<u64>,
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, path).inspect_err(|_| drop(std::fs::remove_file(&tmp)))?;
    Ok(())
}

fn log_error(result: Result<()>) {
    if let Err(error) = result {
        log::warn!("play time: {error:#}");
    }
}

impl Playtime {
    pub fn new(paths: LauncherPaths) -> Self {
        let this = Self { paths, state: Arc::default(), process_start };
        this.recover(crate::util::now_ms());
        this
    }

    fn active_file(&self) -> PathBuf {
        self.paths.data().join("playtime-active.json")
    }
    fn sessions_file(&self) -> PathBuf {
        self.paths.data().join("playtime.json")
    }

    fn read_sessions(&self) -> Result<Vec<Session>> {
        match std::fs::read(self.sessions_file()) {
            Ok(data) => serde_json::from_slice(&data).context("遊玩紀錄檔已損壞"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e).context("無法讀取遊玩紀錄"),
        }
    }

    fn save_active(&self, state: &State) {
        let path = self.active_file();
        log_error(if state.active.is_empty() {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }
        } else {
            write(&path, &state.active.values().collect::<Vec<_>>())
        });
    }

    fn append(&self, session: Session) {
        if session.played < SHORTEST {
            return;
        }
        log_error((|| {
            let mut sessions = match self.read_sessions() {
                Ok(sessions) => sessions,
                Err(error) if self.sessions_file().is_file() => {
                    // Keep the unreadable file instead of overwriting it.
                    let backup = self.paths.data().join(format!("playtime-damaged-{}.json", session.end));
                    std::fs::rename(self.sessions_file(), backup).context(error)?;
                    vec![]
                }
                Err(error) => return Err(error),
            };
            // Two open launchers may both have watched the same game.
            let same = |s: &&mut Session| s.instance_id == session.instance_id && s.start == session.start;
            match sessions.iter_mut().find(same) {
                Some(known) if known.played >= session.played => {}
                Some(known) => *known = session,
                None => sessions.push(session),
            }
            write(&self.sessions_file(), &sessions)
        })());
    }

    /// Follows the state changes of games this launcher runs.
    pub fn on_process_state(&self, state: &InstanceProcessState) {
        let now = crate::util::now_ms();
        match (state.status, state.pid) {
            (ProcessStatus::Running, Some(pid)) => self.begin(&state.instance_id, pid, now),
            (ProcessStatus::Exited | ProcessStatus::Failed, _) => self.finish(&state.instance_id, now),
            _ => {}
        }
    }

    fn begin(&self, id: &str, pid: u32, now: i64) {
        {
            let mut state = self.state.lock().unwrap();
            if state.active.get(id).is_some_and(|a| a.pid == pid) {
                return;
            }
            // Left over from an earlier run of the launcher.
            if let Some(old) = state.active.remove(id) {
                self.append(old.session);
            }
            let name = std::fs::read(self.paths.instances().join(id).join("instance.json"))
                .ok()
                .and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok())
                .and_then(|v| Some(v.get("name")?.as_str()?.to_string()))
                .unwrap_or_else(|| id.to_string());
            let session = Session { instance_id: id.into(), name, start: now, end: now, played: 0 };
            let process_start = (self.process_start)(pid);
            state.active.insert(id.into(), Active { session, pid, process_start, orphan: false });
            self.save_active(&state);
        }
        self.start_ticking();
    }

    fn finish(&self, id: &str, now: i64) {
        let mut state = self.state.lock().unwrap();
        let Some(mut active) = state.active.remove(id) else { return };
        advance(&mut active.session, now);
        self.append(active.session);
        self.save_active(&state);
    }

    fn recover(&self, now: i64) {
        let Ok(data) = std::fs::read(self.active_file()) else { return };
        let entries: Vec<Active> = serde_json::from_slice(&data).unwrap_or_default();
        {
            let mut state = self.state.lock().unwrap();
            for mut active in entries {
                let alive = active.process_start.is_some() && (self.process_start)(active.pid) == active.process_start;
                let session = &mut active.session;
                if alive {
                    session.played += (now - session.end).max(0);
                    session.end = now.max(session.end);
                    active.orphan = true;
                    state.active.insert(active.session.instance_id.clone(), active);
                    continue;
                }
                let log = self.paths.instances().join(&session.instance_id).join("logs").join("latest.log");
                let closed = std::fs::metadata(log)
                    .and_then(|m| m.modified())
                    .map(|t| chrono::DateTime::<chrono::Utc>::from(t).timestamp_millis())
                    .unwrap_or(0);
                if closed > session.end && closed <= now {
                    session.played += closed - session.end;
                    session.end = closed;
                }
                self.append(active.session);
            }
            self.save_active(&state);
            if state.active.is_empty() {
                return;
            }
        }
        self.start_ticking();
    }

    fn start_ticking(&self) {
        {
            let mut state = self.state.lock().unwrap();
            if std::mem::replace(&mut state.ticking, true) {
                return;
            }
        }
        let this = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(TICK);
            if !this.tick(crate::util::now_ms()) {
                break;
            }
        });
    }

    /// Returns whether a game is still running.
    fn tick(&self, now: i64) -> bool {
        let mut state = self.state.lock().unwrap();
        let mut closed = vec![];
        for (id, active) in &mut state.active {
            advance(&mut active.session, now);
            if active.orphan && (self.process_start)(active.pid) != active.process_start {
                closed.push(id.clone());
            }
        }
        for id in closed {
            if let Some(active) = state.active.remove(&id) {
                self.append(active.session);
            }
        }
        self.save_active(&state);
        state.ticking = !state.active.is_empty();
        state.ticking
    }

    /// `names` are the instances that exist now, by id.
    pub fn stats(&self, names: &HashMap<String, String>) -> Result<PlaytimeStats> {
        let now = crate::util::now_ms();
        let mut running = vec![];
        let mut sessions = {
            let state = self.state.lock().unwrap();
            for active in state.active.values() {
                let mut session = active.session.clone();
                advance(&mut session, now);
                running.push(session);
            }
            self.read_sessions()?
        };
        let active: Vec<String> = running.iter().map(|s| s.instance_id.clone()).collect();
        sessions.extend(running);
        Ok(summarize(&sessions, &active, names, Local::now().date_naive()))
    }
}

fn advance(session: &mut Session, now: i64) {
    let passed = now - session.end;
    if passed > 0 && passed <= SLEEP_GAP {
        session.played += passed;
    }
    session.end = session.end.max(now);
}

fn summarize(sessions: &[Session], running: &[String], names: &HashMap<String, String>, today: NaiveDate) -> PlaytimeStats {
    let mut instances: HashMap<&str, InstancePlaytime> = HashMap::new();
    let mut days: BTreeMap<NaiveDate, i64> =
        (0..30).filter_map(|n| Some((today.checked_sub_days(chrono::Days::new(n))?, 0))).collect();
    for session in sessions {
        let entry = instances.entry(&session.instance_id).or_insert_with(|| InstancePlaytime {
            instance_id: session.instance_id.clone(),
            name: String::new(),
            played: 0,
            sessions: 0,
            last_played: 0,
            running: running.contains(&session.instance_id),
        });
        entry.played += session.played;
        entry.sessions += 1;
        if session.end >= entry.last_played {
            entry.last_played = session.end;
            entry.name = names.get(&session.instance_id).unwrap_or(&session.name).clone();
        }
        // A session over midnight counts for both days.
        let (Some(start), Some(end)) =
            (Local.timestamp_millis_opt(session.start).single(), Local.timestamp_millis_opt(session.end).single())
        else {
            continue;
        };
        let length = (session.end - session.start).max(1) as f64;
        for (day, played) in days.range_mut(start.date_naive()..=end.date_naive().max(start.date_naive())) {
            let edge = |d: NaiveDate| {
                Local.from_local_datetime(&d.and_time(chrono::NaiveTime::MIN)).earliest().map(|t| t.timestamp_millis())
            };
            let (Some(from), Some(to)) = (edge(*day), day.succ_opt().and_then(edge)) else { continue };
            let overlap = (session.end.min(to) - session.start.max(from)).max(0) as f64;
            *played += (session.played as f64 * overlap / length) as i64;
        }
    }
    let mut instances: Vec<InstancePlaytime> = instances.into_values().collect();
    instances.sort_by(|a, b| b.played.cmp(&a.played).then_with(|| a.instance_id.cmp(&b.instance_id)));
    PlaytimeStats {
        total: sessions.iter().map(|s| s.played).sum(),
        sessions: sessions.len(),
        since: sessions.iter().map(|s| s.start).min(),
        instances,
        days: days.into_iter().map(|(d, played)| DayPlaytime { date: d.to_string(), played }).collect(),
    }
}

/// Creation time of a running process, `None` when there is none.
#[cfg(windows)]
fn process_start(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    const NONE: FILETIME = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    // SAFETY: the handle is checked, used only here and closed once; the
    // output pointers are valid for the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (NONE, NONE, NONE, NONE);
        let known = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0;
        let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        (known && running).then_some((created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64)
    }
}

#[cfg(not(windows))]
fn process_start(pid: u32) -> Option<u64> {
    let meta = std::fs::metadata(format!("/proc/{pid}")).ok()?;
    Some(meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    fn setup(process_start: fn(u32) -> Option<u64>) -> (tempfile::TempDir, Playtime) {
        let dir = tempfile::tempdir().unwrap();
        let paths = LauncherPaths::new(dir.path(), dir.path().join("dl"));
        let instance = paths.instances().join("a");
        std::fs::create_dir_all(instance.join("logs")).unwrap();
        std::fs::write(instance.join("instance.json"), r#"{"name":"Pack"}"#).unwrap();
        let playtime = Playtime { paths, state: Arc::default(), process_start };
        // The tests call `tick` themselves.
        playtime.state.lock().unwrap().ticking = true;
        (dir, playtime)
    }
    /// The launcher after a restart.
    fn restart(old: &Playtime) -> Playtime {
        let state = Arc::new(Mutex::new(State { ticking: true, ..Default::default() }));
        Playtime { state, ..old.clone() }
    }

    #[test]
    fn counts_running_time_without_sleep() {
        let (_dir, p) = setup(|_| Some(1));
        p.begin("a", 7, 0);
        for n in 1..=4 {
            assert!(p.tick(n * MINUTE));
        }
        // Asleep for an hour, then played one more minute.
        p.tick(64 * MINUTE);
        p.finish("a", 65 * MINUTE);
        let sessions = p.read_sessions().unwrap();
        assert_eq!(sessions, [Session { instance_id: "a".into(), name: "Pack".into(), start: 0, end: 65 * MINUTE, played: 5 * MINUTE }]);
        assert!(!p.active_file().exists() && !p.tick(66 * MINUTE));
        // A failed start is not play time.
        p.begin("a", 8, 70 * MINUTE);
        p.finish("a", 70 * MINUTE + 3000);
        assert_eq!(p.read_sessions().unwrap().len(), 1);
    }

    #[test]
    fn game_outlives_the_launcher() {
        let (_dir, p) = setup(|_| Some(1));
        p.begin("a", 7, 0);
        p.tick(MINUTE);
        let mut p = restart(&p);
        p.recover(30 * MINUTE);
        assert!(p.read_sessions().unwrap().is_empty());
        p.process_start = |_| None;
        assert!(!p.tick(31 * MINUTE));
        assert_eq!(p.read_sessions().unwrap()[0].played, 31 * MINUTE);
    }

    #[test]
    fn two_launchers_count_once() {
        let (_dir, p) = setup(|_| Some(1));
        p.begin("a", 7, 0);
        let mut second = restart(&p);
        second.recover(MINUTE);
        second.process_start = |_| None;
        p.finish("a", 2 * MINUTE);
        second.tick(3 * MINUTE);
        let sessions = p.read_sessions().unwrap();
        assert_eq!((sessions.len(), sessions[0].played), (1, 3 * MINUTE));
    }

    #[test]
    fn game_closed_while_the_launcher_was_away() {
        // The pid now belongs to another process.
        let (_dir, p) = setup(|pid| (pid == 7).then_some(1));
        let now = crate::util::now_ms();
        p.begin("a", 7, now - 60 * MINUTE);
        p.tick(now - 59 * MINUTE);
        let log = p.paths.instances().join("a/logs/latest.log");
        std::fs::write(&log, "x").unwrap();
        let closed = std::time::SystemTime::now() - Duration::from_secs(20 * 60);
        std::fs::File::options().write(true).open(&log).unwrap().set_modified(closed).unwrap();
        let mut p = restart(&p);
        p.process_start = |_| Some(2);
        p.recover(now);
        let minutes = p.read_sessions().unwrap()[0].played as f64 / MINUTE as f64;
        assert!((39.0..41.0).contains(&minutes), "{minutes}");
        assert!(!p.active_file().exists());

        // Without a newer log only the observed time counts.
        p.process_start = |_| Some(1);
        p.begin("a", 7, now);
        p.tick(now + MINUTE);
        let mut p = restart(&p);
        p.process_start = |_| None;
        p.recover(now + 60 * MINUTE);
        assert_eq!(p.read_sessions().unwrap()[1].played, MINUTE);
    }

    #[test]
    fn keeps_damaged_history() {
        let (dir, p) = setup(|_| Some(1));
        std::fs::write(p.sessions_file(), "broken").unwrap();
        assert!(p.stats(&HashMap::new()).is_err());
        p.begin("a", 7, 0);
        p.finish("a", MINUTE);
        assert_eq!(p.read_sessions().unwrap().len(), 1);
        let kept = std::fs::read_to_string(dir.path().join(format!("playtime-damaged-{MINUTE}.json"))).unwrap();
        assert_eq!(kept, "broken");
    }

    #[test]
    fn splits_days_at_midnight() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let midnight = Local.from_local_datetime(&today.and_time(chrono::NaiveTime::MIN)).unwrap().timestamp_millis();
        let session = |id: &str, start: i64, end: i64| Session {
            instance_id: id.into(), name: format!("old {id}"), start, end, played: end - start,
        };
        let sessions = [
            session("a", midnight - 30 * MINUTE, midnight + 60 * MINUTE),
            session("b", midnight + 60 * MINUTE, midnight + 70 * MINUTE),
            session("a", midnight - 100 * 1440 * MINUTE, midnight - 100 * 1440 * MINUTE + MINUTE),
        ];
        let names = HashMap::from([("a".to_string(), "New".to_string())]);
        let stats = summarize(&sessions, &["b".into()], &names, today);
        assert_eq!((stats.total, stats.sessions, stats.days.len()), (101 * MINUTE, 3, 30));
        assert_eq!(stats.days[29].played, 70 * MINUTE);
        assert_eq!(stats.days[28].played, 30 * MINUTE);
        let list: Vec<_> = stats.instances.iter().map(|i| (i.name.as_str(), i.sessions, i.running)).collect();
        assert_eq!(list, [("New", 2, false), ("old b", 1, true)]);
    }

    #[test]
    fn recognizes_processes() {
        let own = process_start(std::process::id());
        assert!(own.is_some() && own == process_start(std::process::id()));
        let mut child = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/C", "exit 0"]).spawn().unwrap()
        } else {
            std::process::Command::new("true").spawn().unwrap()
        };
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(process_start(pid), None);
    }
}
