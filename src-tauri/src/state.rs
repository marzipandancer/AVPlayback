use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tokio::sync::broadcast;

/// 3000 belongs to RunTime; PlayBack defaults one block up so both apps can
/// run on the same show machine.
pub const DEFAULT_PORT: u16 = 3100;

/// A second TAKE of "the cued clip" inside this window is ignored: a double
/// tap on Space must not roll two clips.
const TAKE_GUARD: Duration = Duration::from_millis(350);

/// Clock ticks from the main deck that must disagree with this deck (which
/// clip, playing or not) in a row before a backup re-aligns itself. One tick
/// of disagreement is normal at a clip boundary; two means it missed
/// something (it joined late, or a command never arrived).
const SYNC_MISMATCH_TICKS: u32 = 2;

pub fn epoch_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    /// Stable id ("c1", "c2", …) used by commands and the /media/:id route.
    pub id: String,
    pub path: String,
    pub name: String,
    /// Probed by the control view from the media metadata; None = not yet
    /// probed, Some(0.0) = unreadable file.
    pub duration_ms: Option<f64>,
    /// The file was gone when the playlist was loaded or refreshed.
    pub missing: bool,
    /// Loop this clip when it ends, overriding the global end mode.
    #[serde(rename = "loop", default)]
    pub looping: bool,
    /// Trim: playback starts here (Mark In).
    #[serde(default)]
    pub in_ms: f64,
    /// Trim: playback ends here (Mark Out); None = play to the file's end.
    #[serde(default)]
    pub out_ms: Option<f64>,
    /// Per-clip audio level, multiplied with the master volume.
    #[serde(default = "default_gain")]
    pub gain: f64,
    /// Content fingerprint, set on clips that arrived via playlist
    /// mirroring (their files live in the managed sync-media cache).
    #[serde(default)]
    pub fp: Option<String>,
    /// What ffprobe found in the file and whether this machine can play it.
    /// None = not examined yet (or ffprobe is unavailable).
    #[serde(default)]
    pub media: Option<crate::media::MediaInfo>,
}

fn default_gain() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

impl Clip {
    /// Effective end of the clip: the out point, else the probed duration,
    /// else unknown (0 = "no end enforced yet").
    pub fn out_effective(&self, file_duration_ms: f64) -> f64 {
        self.out_ms.unwrap_or(if file_duration_ms > 0.0 {
            file_duration_ms
        } else {
            self.duration_ms.unwrap_or(0.0)
        })
    }
}

/// What the output does when the playing clip reaches its end (a clip with
/// its Loop checkbox set loops instead, regardless of this mode).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndMode {
    /// Pause on the last frame.
    Hold,
    /// Cut to black.
    Black,
    /// Play the next clip in the list immediately.
    Next,
    /// Load the next clip paused on its first frame.
    CueNext,
}

/// How the output maps video onto the screen.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Aspect {
    /// Letterbox/pillarbox to preserve the file's aspect (default).
    Fit,
    /// Fill the screen, cropping edges.
    Fill,
    /// Stretch to the screen's aspect.
    Stretch,
    /// Force a 16:9 frame, fitted to the screen.
    R16x9,
    /// Force a 4:3 frame, fitted to the screen.
    R4x3,
}

/// Global output geometry correction.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Geometry {
    pub scale: f64,
    pub aspect: Aspect,
}

impl Default for Geometry {
    fn default() -> Self {
        Self { scale: 1.0, aspect: Aspect::Fit }
    }
}

/// Playback runtime. The output window's <video> element is the authority
/// for position/duration and reports back via MediaStatus; between reports
/// `rebase` extrapolates so serialized snapshots are always current, exactly
/// like RunTime's timer.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportState {
    /// Clip loaded in the output, or None = black.
    pub current: Option<String>,
    pub playing: bool,
    pub position_ms: f64,
    pub duration_ms: f64,
    /// Bumped whenever the output must (re)load media.
    pub load_seq: u64,
    /// Bumped to command a seek to `seek_ms`.
    pub seek_seq: u64,
    pub seek_ms: f64,
    pub volume: f64,
    pub muted: bool,
    /// Playback failure reported by the output ("format not supported…"),
    /// surfaced on the control window. Cleared by the next load.
    #[serde(default)]
    pub error: Option<String>,
    /// Where a fresh load starts: the clip's in point, or the main deck's
    /// position when a backup joins mid-clip.
    #[serde(default)]
    pub start_ms: f64,
    /// Mark Out was pressed while this pass was playing: the out point is
    /// stored but not enforced until the next load or seek, so marking a
    /// clip never cuts it off on program.
    #[serde(default)]
    pub ignore_out: bool,
    #[serde(skip)]
    pub last: Option<Instant>,
    /// The output has shown the media clock moving since it was last
    /// started. Until then the position is held where it was started: a clip
    /// takes a moment to roll after a TAKE, and a clock that runs ahead of
    /// the picture is what a backup deck would chase.
    #[serde(skip)]
    pub rolling: bool,
    /// Where the clock is held until the output shows it moving.
    #[serde(skip)]
    pub hold_ms: f64,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            current: None,
            playing: false,
            position_ms: 0.0,
            duration_ms: 0.0,
            load_seq: 0,
            seek_seq: 0,
            seek_ms: 0.0,
            volume: 1.0,
            muted: false,
            error: None,
            start_ms: 0.0,
            ignore_out: false,
            last: None,
            rolling: false,
            hold_ms: 0.0,
        }
    }
}

impl TransportState {
    /// Fold elapsed wall time into `position_ms` so snapshots taken between
    /// output reports don't jump backwards. The next MediaStatus report
    /// overwrites the extrapolation with the real media position.
    pub(crate) fn rebase(&mut self) {
        let now = Instant::now();
        if self.playing && self.rolling {
            if let Some(last) = self.last {
                self.position_ms += now.saturating_duration_since(last).as_secs_f64() * 1000.0;
                if self.duration_ms > 0.0 && self.position_ms > self.duration_ms {
                    self.position_ms = self.duration_ms;
                }
            }
        }
        self.last = Some(now);
    }

    /// `duration_ms` seeds the file duration from the probed playlist value
    /// so progress rendering works even before (or without) the output's
    /// first report — occluded output windows get their timers napped by
    /// macOS. Reports refine it with the media engine's exact figure.
    fn load(&mut self, id: Option<String>, playing: bool, start_ms: f64, duration_ms: f64) {
        self.current = id;
        self.playing = playing && self.current.is_some();
        self.position_ms = start_ms.max(0.0);
        self.start_ms = self.position_ms;
        self.duration_ms = duration_ms.max(0.0);
        self.load_seq += 1;
        self.error = None;
        self.ignore_out = false;
        self.hold();
    }

    /// (Re)start the clock from the current position: it stays there until
    /// the output reports it moving.
    pub(crate) fn hold(&mut self) {
        self.rolling = false;
        self.hold_ms = self.position_ms;
        self.last = Some(Instant::now());
    }

    fn seek(&mut self, ms: f64) {
        let max = if self.duration_ms > 0.0 {
            // Stay shy of the very end so a forward jump can't fire `ended`.
            (self.duration_ms - 100.0).max(0.0)
        } else {
            f64::MAX
        };
        self.seek_ms = ms.clamp(0.0, max);
        self.position_ms = self.seek_ms;
        self.seek_seq += 1;
        self.ignore_out = false;
        self.hold();
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Iface {
    pub name: String,
    pub ip: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Network {
    pub port: u16,
    /// Interface name to bind to; None = all interfaces.
    pub iface: Option<String>,
    /// The IP shown to the user for building remote URLs.
    pub ip: String,
    pub interfaces: Vec<Iface>,
    pub control_url: String,
    pub output_url: String,
    pub error: Option<String>,
}

impl Default for Network {
    fn default() -> Self {
        let mut n = Self {
            port: DEFAULT_PORT,
            iface: None,
            ip: "127.0.0.1".into(),
            interfaces: Vec::new(),
            control_url: String::new(),
            output_url: String::new(),
            error: None,
        };
        n.rebuild_urls();
        n
    }
}

impl Network {
    pub fn rebuild_urls(&mut self) {
        self.control_url = format!("http://{}:{}/control", self.ip, self.port);
        self.output_url = format!("http://{}:{}/output", self.ip, self.port);
    }

    pub fn bind_ip(&self) -> std::net::IpAddr {
        if let Some(name) = &self.iface {
            if let Some(i) = self.interfaces.iter().find(|i| &i.name == name) {
                if let Ok(ip) = i.ip.parse() {
                    return ip;
                }
            }
        }
        std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
    }
}

/// Another PlayBack instance seen on the network (via sync beacons).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub name: String,
    /// "ip:port" of the peer's built-in server.
    pub addr: String,
    /// The peer's app version; None for builds older than 0.2 (they don't
    /// announce it).
    #[serde(default)]
    pub version: Option<String>,
    /// Beacon instance id — one instance beacons on several interfaces, so
    /// peers dedupe on this rather than on the address.
    #[serde(skip)]
    pub id: u64,
    #[serde(skip, default = "Instant::now")]
    pub last_seen: Instant,
    /// When a beacon last came from `addr` itself.
    #[serde(skip, default = "Instant::now")]
    pub addr_seen: Instant,
}

/// Main side: what the linked backup deck last said about itself.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    pub version: String,
    /// The backup's operator has accepted this deck as its main.
    pub accepted: bool,
    /// Why the backup turned the link down, in words, if it did.
    pub refused: Option<String>,
    /// The backup's measured offset from this deck (ms; + = ahead).
    pub offset_ms: Option<f64>,
}

/// Backup side: the main deck that is driving this one.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MainInfo {
    pub name: String,
    pub addr: String,
    pub version: String,
    /// False until this deck's operator accepts (decks accepted before are
    /// remembered by name).
    pub accepted: bool,
    #[serde(skip)]
    pub conn: u64,
}

/// Built-in Simple Sync: a main deck mirrors its show commands to one
/// selected backup deck, which sync-rolls its own copy of the media.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    /// Peers currently beaconing on the LAN.
    pub peers: Vec<Peer>,
    /// The backup deck ("ip:port") selected to follow this one, if any.
    pub follower: Option<String>,
    /// Live connection to the follower is up.
    pub linked: bool,
    /// Playlist mirroring status ("", "scanning…", "uploading 1/3: name",
    /// "mirrored", "mirror error: …").
    pub mirror: String,
    /// Main side: the linked backup's answer and health.
    pub backup: Option<BackupInfo>,
    /// Backup side: the main deck driving this one, if any.
    pub main: Option<MainInfo>,
    /// Backup side: this deck's measured offset from the main (ms; + =
    /// ahead), reported by the output while it chases.
    pub offset_ms: Option<f64>,
    /// Backup side: this deck's own playlist was set aside when it became a
    /// backup and can be restored.
    pub own_saved: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    /// The display holding the menu bar / taskbar (the operator's screen).
    #[serde(default)]
    pub primary: bool,
}

/// A display remembered by what it is, not by its place in the list — the
/// list order changes when cables are re-plugged.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorKey {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

impl MonitorKey {
    fn of(m: &MonitorInfo) -> Self {
        Self { name: m.name.clone(), width: m.width, height: m.height }
    }
}

pub fn resolve_monitor(monitors: &[MonitorInfo], key: &MonitorKey) -> Option<usize> {
    monitors
        .iter()
        .position(|m| m.name == key.name && m.width == key.width && m.height == key.height)
        .or_else(|| monitors.iter().position(|m| m.name == key.name))
        .or_else(|| {
            monitors
                .iter()
                .position(|m| !m.primary && m.width == key.width && m.height == key.height)
        })
}

/// Something the operator should know about, shown in a strip at the top of
/// the control window (never on the program output).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    /// Stable key, so its source can replace or clear it.
    pub key: String,
    /// "error" (something is not working) or "warn".
    pub level: String,
    pub text: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// "" (not checked), "checking", "current", "available", "installing",
    /// "ready" (installed, restart to finish) or "error".
    pub status: String,
    pub version: Option<String>,
    pub detail: Option<String>,
}

/// Key bindings for operator actions in the control view. Each binding is a
/// combo string built by the frontend from `KeyboardEvent.code` plus modifier
/// prefixes (e.g. "Space", "KeyK", "Shift+KeyL"); `code` names physical keys,
/// so bindings survive keyboard-layout differences across machines.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hotkeys {
    pub take: Option<String>,
    pub play_pause: Option<String>,
    pub kill: Option<String>,
    pub restart: Option<String>,
    pub prev_clip: Option<String>,
    pub next_clip: Option<String>,
    pub jump_back: Option<String>,
    pub jump_fwd: Option<String>,
    #[serde(default = "default_mark_in")]
    pub mark_in: Option<String>,
    #[serde(default = "default_mark_out")]
    pub mark_out: Option<String>,
    pub launch_output: Option<String>,
    pub toggle_fullscreen: Option<String>,
}

fn default_mark_in() -> Option<String> {
    Some("KeyI".into())
}

fn default_mark_out() -> Option<String> {
    Some("KeyO".into())
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            take: Some("Space".into()),
            play_pause: Some("KeyP".into()),
            kill: Some("KeyK".into()),
            restart: Some("KeyR".into()),
            prev_clip: Some("ArrowUp".into()),
            next_clip: Some("ArrowDown".into()),
            jump_back: Some("ArrowLeft".into()),
            jump_fwd: Some("ArrowRight".into()),
            mark_in: default_mark_in(),
            mark_out: default_mark_out(),
            launch_output: Some("KeyL".into()),
            toggle_fullscreen: Some("KeyF".into()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HotkeyAction {
    Take,
    PlayPause,
    Kill,
    Restart,
    PrevClip,
    NextClip,
    JumpBack,
    JumpFwd,
    MarkIn,
    MarkOut,
    LaunchOutput,
    ToggleFullscreen,
}

pub const HOTKEY_ACTIONS: [HotkeyAction; 12] = [
    HotkeyAction::Take,
    HotkeyAction::PlayPause,
    HotkeyAction::Kill,
    HotkeyAction::Restart,
    HotkeyAction::PrevClip,
    HotkeyAction::NextClip,
    HotkeyAction::JumpBack,
    HotkeyAction::JumpFwd,
    HotkeyAction::MarkIn,
    HotkeyAction::MarkOut,
    HotkeyAction::LaunchOutput,
    HotkeyAction::ToggleFullscreen,
];

impl Hotkeys {
    fn slot_mut(&mut self, action: HotkeyAction) -> &mut Option<String> {
        match action {
            HotkeyAction::Take => &mut self.take,
            HotkeyAction::PlayPause => &mut self.play_pause,
            HotkeyAction::Kill => &mut self.kill,
            HotkeyAction::Restart => &mut self.restart,
            HotkeyAction::PrevClip => &mut self.prev_clip,
            HotkeyAction::NextClip => &mut self.next_clip,
            HotkeyAction::JumpBack => &mut self.jump_back,
            HotkeyAction::JumpFwd => &mut self.jump_fwd,
            HotkeyAction::MarkIn => &mut self.mark_in,
            HotkeyAction::MarkOut => &mut self.mark_out,
            HotkeyAction::LaunchOutput => &mut self.launch_output,
            HotkeyAction::ToggleFullscreen => &mut self.toggle_fullscreen,
        }
    }

    fn sanitize(&mut self) {
        let mut seen: Vec<String> = Vec::new();
        for action in HOTKEY_ACTIONS {
            let slot = self.slot_mut(action);
            match slot {
                Some(b) if valid_binding(b) && !seen.contains(b) => seen.push(b.clone()),
                _ => *slot = None,
            }
        }
    }
}

fn valid_binding(b: &str) -> bool {
    !b.is_empty()
        && b.len() <= 48
        && !b.ends_with('+')
        && b.chars().all(|c| c.is_ascii_alphanumeric() || c == '+')
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppState {
    pub version: String,
    pub clips: Vec<Clip>,
    /// The cued clip: what TAKE plays next. Independent of `transport.current`.
    pub selected: Option<String>,
    pub end_mode: EndMode,
    pub geometry: Geometry,
    pub transport: TransportState,
    pub hotkeys: Hotkeys,
    /// Open the output window fullscreen as soon as it launches (only when
    /// there is a second display to put it on).
    pub launch_fullscreen: bool,
    pub network: Network,
    pub monitors: Vec<MonitorInfo>,
    /// Where `monitor_key` sits in `monitors` right now; None = automatic,
    /// or the chosen display isn't connected.
    pub selected_monitor: Option<usize>,
    /// The display chosen for the output.
    pub monitor_key: Option<MonitorKey>,
    /// Displays the output stretches across as one canvas (two or more =
    /// span mode). Empty = single display.
    pub span: Vec<MonitorKey>,
    pub sync: SyncState,
    /// Show Lock: only take, pause, kill, cueing and audio stay live.
    pub show_lock: bool,
    /// Bumped each time the lock swallowed a command, so the UI can flash.
    pub lock_denied: u64,
    /// Show the program preview in the control window (a second decode of
    /// the playing file).
    pub preview_enabled: bool,
    /// Show hover hints on the controls.
    pub hints_enabled: bool,
    /// The first-run quick start has been seen.
    pub quick_start_seen: bool,
    pub alerts: Vec<Alert>,
    /// The operator asked to close the app while a clip is loaded.
    pub quit_prompt: bool,
    pub update: UpdateState,
    /// The native output window exists.
    pub output_open: bool,
    /// File conversion in progress, if any.
    pub convert: Option<crate::media::ConvertJob>,
    /// What this machine's media engine can play, from a live test.
    pub formats: Option<serde_json::Value>,
    /// ffmpeg/ffprobe were found (bundled with the app or on the PATH).
    pub ffmpeg: bool,
    #[serde(skip)]
    pub next_clip_id: u64,
    /// Main decks this deck's operator has accepted as its main, by name.
    #[serde(skip)]
    pub trusted_mains: Vec<String>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            // Real value comes from tauri.conf.json via set_version() at startup.
            version: String::new(),
            clips: Vec::new(),
            selected: None,
            end_mode: EndMode::Hold,
            geometry: Geometry::default(),
            transport: TransportState::default(),
            hotkeys: Hotkeys::default(),
            launch_fullscreen: true,
            network: Network::default(),
            monitors: Vec::new(),
            selected_monitor: None,
            monitor_key: None,
            span: Vec::new(),
            sync: SyncState::default(),
            show_lock: false,
            lock_denied: 0,
            preview_enabled: true,
            hints_enabled: true,
            quick_start_seen: false,
            alerts: Vec::new(),
            quit_prompt: false,
            update: UpdateState::default(),
            output_open: false,
            convert: None,
            formats: None,
            ffmpeg: false,
            next_clip_id: 1,
            trusted_mains: Vec::new(),
        }
    }
}

/// A clip the deck can actually roll: present on disk and not flagged
/// unplayable by the probe (duration Some(0) = the media engine refused it).
/// Unprobed clips (None) get the benefit of the doubt.
fn playable(c: &Clip) -> bool {
    !c.missing && c.duration_ms.map(|d| d > 0.0).unwrap_or(true)
}

impl AppState {
    pub fn clip(&self, id: &str) -> Option<&Clip> {
        self.clips.iter().find(|c| c.id == id)
    }

    /// In point of a clip, for starting positions.
    fn clip_in(&self, id: &str) -> f64 {
        self.clip(id).map(|c| c.in_ms).unwrap_or(0.0)
    }

    /// The clip after `id` in playlist order, skipping anything unplayable
    /// so an auto-advancing show never stalls on a bad file.
    fn next_after(&self, id: &str) -> Option<String> {
        let i = self.clips.iter().position(|c| c.id == id)?;
        self.clips[i + 1..]
            .iter()
            .find(|c| playable(c))
            .map(|c| c.id.clone())
    }

    /// Advance the cued clip past `taken`, unless the operator has already
    /// cued something else by hand.
    fn advance_selection(&mut self, taken: &str) {
        if self.selected.as_deref() == Some(taken) || self.selected.is_none() {
            self.selected = self.next_after(taken);
        }
    }

    fn add_clip(&mut self, path: String) {
        let name = std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let missing = !std::path::Path::new(&path).is_file();
        let id = format!("c{}", self.next_clip_id);
        self.next_clip_id += 1;
        self.clips.push(Clip {
            id: id.clone(),
            path,
            name,
            duration_ms: None,
            missing,
            looping: false,
            in_ms: 0.0,
            out_ms: None,
            gain: 1.0,
            fp: None,
            media: None,
        });
        if self.selected.is_none() && !missing && self.transport.current.is_none() {
            self.selected = Some(id);
        }
    }

    /// The row a main deck is talking about. Content can sit in a playlist
    /// twice, so the row number breaks ties; with no fingerprint (the main
    /// had not hashed the file yet) the row number is all there is.
    fn resolve_clip(&self, fp: &Option<String>, index: Option<usize>) -> Option<usize> {
        match fp {
            Some(fp) => {
                if let Some(i) = index {
                    if self.clips.get(i).and_then(|c| c.fp.as_deref()) == Some(fp.as_str()) {
                        return Some(i);
                    }
                }
                self.clips
                    .iter()
                    .position(|c| c.fp.as_deref() == Some(fp.as_str()))
            }
            None => index.filter(|i| *i < self.clips.len()),
        }
    }
}

/// Accept anything that plausibly holds video and let the probe judge
/// playability — silently ignoring a dropped .avi reads as a bug, while an
/// added-but-flagged clip explains itself.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "webm", "mpg", "mpeg", "avi", "mkv", "wmv", "flv",
    "ts", "m2ts", "mts", "3gp", "mxf", "ogv",
];

fn is_video_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .map(|e| {
            let e = e.to_string_lossy().to_ascii_lowercase();
            VIDEO_EXTENSIONS.contains(&e.as_str())
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Persistence — the subset of state that survives a restart
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Persisted {
    #[serde(default)]
    clips: Vec<Clip>,
    #[serde(default = "default_end_mode")]
    end_mode: EndMode,
    #[serde(default)]
    geometry: Geometry,
    #[serde(default)]
    hotkeys: Hotkeys,
    #[serde(default = "default_true")]
    launch_fullscreen: bool,
    /// Legacy (0.1.x): the display's place in the list. Read once to seed
    /// `monitor_key`, never written.
    #[serde(default, skip_serializing)]
    selected_monitor: Option<usize>,
    #[serde(default)]
    monitor_key: Option<MonitorKey>,
    #[serde(default)]
    span: Vec<MonitorKey>,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default)]
    iface: Option<String>,
    #[serde(default = "default_volume")]
    volume: f64,
    #[serde(default)]
    muted: bool,
    #[serde(default)]
    follower: Option<String>,
    #[serde(default)]
    show_lock: bool,
    #[serde(default = "default_true")]
    preview_enabled: bool,
    #[serde(default = "default_true")]
    hints_enabled: bool,
    #[serde(default)]
    quick_start_seen: bool,
    #[serde(default)]
    trusted_mains: Vec<String>,
}

fn default_end_mode() -> EndMode {
    EndMode::Hold
}

fn default_volume() -> f64 {
    1.0
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// The folder the app keeps its own files in.
pub fn data_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    persist_path(app)?.parent().map(|p| p.to_path_buf())
}

/// The playlist was changed outside a command (a converted file took a
/// clip's place): have a linked backup mirror it again.
pub fn playlist_changed(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let tx = shared.mirror_tx.lock().unwrap();
    if let Some(tx) = &*tx {
        let _ = tx.send(());
    }
}

pub fn persist_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    // Dev/test override so a second instance can run against its own state.
    if let Ok(p) = std::env::var("PLAYBACK_STATE") {
        return Some(std::path::PathBuf::from(p));
    }
    let dir = app.path_resolver().app_config_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("state.json"))
}

/// Where this deck's own playlist is set aside while it serves as a backup.
fn own_playlist_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    Some(persist_path(app)?.with_file_name("state.before-backup.json"))
}

/// Copy the version from tauri.conf.json (via the compiled-in package info)
/// into the state, so the version shown in the UI can never drift from the
/// one stamped on the installers. Called once at startup.
pub fn set_version(app: &AppHandle) {
    let version = app.package_info().version.to_string();
    let shared = app.state::<Shared>();
    shared.st().version = version;
}

fn persisted_of(st: &AppState) -> Persisted {
    Persisted {
        clips: st.clips.clone(),
        end_mode: st.end_mode,
        geometry: st.geometry,
        hotkeys: st.hotkeys.clone(),
        launch_fullscreen: st.launch_fullscreen,
        selected_monitor: None,
        monitor_key: st.monitor_key.clone(),
        span: st.span.clone(),
        port: st.network.port,
        iface: st.network.iface.clone(),
        volume: st.transport.volume,
        muted: st.transport.muted,
        follower: st.sync.follower.clone(),
        show_lock: st.show_lock,
        preview_enabled: st.preview_enabled,
        hints_enabled: st.hints_enabled,
        quick_start_seen: st.quick_start_seen,
        trusted_mains: st.trusted_mains.clone(),
    }
}

/// Write to a temp file, flush it to disk, then swap it into place: a power
/// pull mid-save leaves either the old file or the new one, never half of
/// one. The previous version is kept beside it as `.bak`.
fn write_atomic(path: &std::path::Path, json: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
    }
    if path.is_file() {
        let _ = std::fs::copy(path, path.with_extension("json.bak"));
    }
    std::fs::rename(&tmp, path)
}

/// Ask for a save. Writes are coalesced by a background thread so a burst of
/// changes (dragging a slider) costs one write.
pub fn save(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let queued = shared
        .save_tx
        .lock()
        .unwrap()
        .as_ref()
        .map(|tx| tx.send(()).is_ok())
        .unwrap_or(false);
    if !queued {
        save_now(app);
    }
}

pub fn save_now(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let p = persisted_of(&shared.st());
    if let Some(path) = persist_path(app) {
        match serde_json::to_string_pretty(&p) {
            Ok(json) => {
                if let Err(e) = write_atomic(&path, &json) {
                    crate::log::line("state", &format!("save failed: {e}"));
                    set_alert(
                        app,
                        "save",
                        Some(("error", format!("The playlist could not be saved to disk: {e}"))),
                    );
                } else {
                    set_alert(app, "save", None);
                }
            }
            Err(e) => crate::log::line("state", &format!("serialize failed: {e}")),
        }
    }
}

pub fn start_saver(app: AppHandle) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    *app.state::<Shared>().save_tx.lock().unwrap() = Some(tx);
    let _ = std::thread::Builder::new().name("saver".into()).spawn(move || {
        while rx.recv().is_ok() {
            std::thread::sleep(Duration::from_millis(150));
            while rx.try_recv().is_ok() {}
            save_now(&app);
        }
    });
}

fn read_persisted(path: &std::path::Path) -> Result<Persisted, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str::<Persisted>(&raw).map_err(|e| e.to_string())
}

pub fn load(app: &AppHandle) {
    let Some(path) = persist_path(app) else { return };
    if !path.is_file() {
        return; // first run
    }
    let mut note: Option<String> = None;
    let mut p = match read_persisted(&path) {
        Ok(p) => p,
        Err(e) => {
            // Never start empty over a damaged file: set it aside where the
            // next save can't overwrite it, and fall back to the last copy.
            let aside = path.with_file_name(format!("state.damaged-{}.json", epoch_ms() as u64));
            let _ = std::fs::rename(&path, &aside);
            crate::log::line("state", &format!("state file unreadable ({e}); kept as {}", aside.display()));
            match read_persisted(&path.with_extension("json.bak")) {
                Ok(p) => {
                    note = Some(format!(
                        "The saved playlist file was damaged, so the previous copy was loaded. Check the playlist. The damaged file was kept as {}.",
                        aside.display()
                    ));
                    p
                }
                Err(_) => {
                    note = Some(format!(
                        "The saved playlist file could not be read, so the playlist is empty. The file was kept as {}.",
                        aside.display()
                    ));
                    return apply_loaded(app, None, note);
                }
            }
        }
    };
    for clip in &mut p.clips {
        clip.missing = !std::path::Path::new(&clip.path).is_file();
        if clip.missing {
            // Re-probe when the file comes back.
            clip.duration_ms = None;
        }
    }
    p.hotkeys.sanitize();
    apply_loaded(app, Some(p), note);
}

fn apply_loaded(app: &AppHandle, p: Option<Persisted>, note: Option<String>) {
    let own_saved = own_playlist_path(app).map(|p| p.is_file()).unwrap_or(false);
    let shared = app.state::<Shared>();
    let mut st = shared.st();
    st.sync.own_saved = own_saved;
    if let Some(text) = note {
        set_alert_locked(&mut st, "state", Some(("error", text)));
    }
    let Some(p) = p else { return };
    // Ids restart from past the highest persisted one.
    st.next_clip_id = p
        .clips
        .iter()
        .filter_map(|c| c.id.strip_prefix('c')?.parse::<u64>().ok())
        .max()
        .map(|m| m + 1)
        .unwrap_or(1);
    st.selected = p.clips.iter().find(|c| !c.missing).map(|c| c.id.clone());
    st.clips = p.clips;
    st.end_mode = p.end_mode;
    st.geometry = p.geometry;
    st.geometry.scale = st.geometry.scale.clamp(0.25, 2.0);
    st.hotkeys = p.hotkeys;
    st.launch_fullscreen = p.launch_fullscreen;
    st.selected_monitor = p.selected_monitor;
    st.monitor_key = p.monitor_key;
    st.span = p.span;
    st.network.port = p.port;
    st.network.iface = p.iface;
    st.transport.volume = p.volume.clamp(0.0, 1.0);
    st.transport.muted = p.muted;
    st.sync.follower = p.follower.filter(|f| f.parse::<std::net::SocketAddr>().is_ok());
    st.show_lock = p.show_lock;
    st.preview_enabled = p.preview_enabled;
    st.hints_enabled = p.hints_enabled;
    st.quick_start_seen = p.quick_start_seen;
    st.trusted_mains = p.trusted_mains;
}

/// Dev/test override so a second instance can bind its own server port.
/// Applied after load so it works with or without a persisted state file.
pub fn apply_env_overrides(app: &AppHandle) {
    if let Ok(port) = std::env::var("PLAYBACK_PORT") {
        if let Ok(port) = port.parse::<u16>() {
            let shared = app.state::<Shared>();
            let mut st = shared.st();
            st.network.port = port;
            st.network.rebuild_urls();
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Where a command came from. Sync commands (a main deck driving this one)
/// are applied but never re-forwarded, and are not subject to Show Lock.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    /// This machine's own windows.
    Local,
    /// A browser on the network.
    Remote,
    /// The PlaybackPro-style control ports (Companion).
    External,
    /// The main deck this one follows.
    Sync,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(
    tag = "type",
    content = "payload",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Command {
    // Playlist
    AddClips { paths: Vec<String> },
    BrowseFiles,
    RemoveClip { id: String },
    MoveClip { id: String, to: usize },
    ClearPlaylist,
    SelectClip { id: String },
    SelectDelta { delta: i32 },
    /// Cue by playlist position (0-based). Used by external control.
    SelectIndex { index: usize },
    /// Cue by content fingerprint (sync: clip ids differ between decks, and
    /// rows can differ while media is still copying).
    SelectFp {
        #[serde(default)]
        fp: Option<String>,
        #[serde(default)]
        index: Option<usize>,
    },
    ClearSelection,
    SetClipDuration { id: String, duration_ms: f64 },
    SetClipLoop { id: String, enabled: bool },
    SetClipGain { id: String, gain: f64 },
    // Transport
    Take { id: Option<String> },
    /// Take by playlist position (0-based); external control.
    TakeIndex { index: usize },
    /// Take by content fingerprint (sync).
    TakeFp {
        #[serde(default)]
        fp: Option<String>,
        #[serde(default)]
        index: Option<usize>,
    },
    PlayPause,
    /// Explicit play state. Sync sends this instead of a toggle, so decks
    /// that ever disagree converge instead of flipping apart.
    SetPlaying { playing: bool },
    Kill,
    Restart,
    Jump { delta_ms: f64 },
    /// Seek to `offset_ms` before the clip's out point ("last 30/20/10").
    JumpToEnd { offset_ms: f64 },
    Seek { ms: f64 },
    MarkIn,
    MarkOut,
    ClearTrim,
    SetEndMode { mode: EndMode },
    SetAspect { aspect: Aspect },
    SetOutputScale { scale: f64 },
    SetVolume { volume: f64 },
    SetMuted { enabled: bool },
    /// Progress report from an output view's <video> element. Position and
    /// duration only — play/pause intent belongs to the operator and is
    /// never overwritten by reports.
    MediaStatus {
        load_seq: u64,
        position_ms: f64,
        duration_ms: f64,
        ended: bool,
        #[serde(default)]
        native: bool,
        /// The output's clock when it sampled the position, so the time the
        /// report spent in transit doesn't skew the playhead.
        #[serde(default)]
        at_epoch_ms: Option<f64>,
        /// The last commanded jump the output had applied when it took this
        /// reading.
        #[serde(default)]
        seek_seq: Option<u64>,
        /// Set when the media engine refused the file (bad codec, corrupt
        /// stream, container mismatch) — stops the transport and surfaces
        /// on the control window.
        #[serde(default)]
        error: Option<String>,
    },
    /// Choose (or clear) the backup deck this one mirrors commands to.
    SetFollower { target: Option<String> },
    /// Full playlist layout pushed by a main deck after media transfer.
    /// Only ever arrives over a sync connection.
    SyncPlaylist { clips: Vec<SyncClipMeta> },
    /// The main deck's playhead, several times a second. Only ever arrives
    /// over a sync connection; the backup's output chases it by nudging its
    /// playback speed.
    SyncClock {
        #[serde(default)]
        fp: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        position_ms: f64,
        playing: bool,
        /// The main's estimate of the one-way network delay.
        #[serde(default)]
        latency_ms: f64,
        /// Stamped by this deck when the message arrived.
        #[serde(default)]
        recv_epoch_ms: f64,
        /// The main's output has shown its clock moving. Before that the
        /// position is where the clip was started, not a running clock.
        #[serde(default = "default_true")]
        rolling: bool,
    },
    /// Backup side: the output's measured offset from the main.
    SyncReport { offset_ms: Option<f64> },
    /// Something the output window needs the operator to know (it never
    /// draws messages itself). None clears it.
    OutputNote { text: Option<String> },
    /// A line for the show log from a window (how long a take took to
    /// roll, and the like).
    ClientLog { text: String },
    /// Backup side: the operator's answer to a main deck asking to drive
    /// this one.
    AcceptMain,
    DeclineMain,
    /// Backup side: put back the playlist this deck had before it became a
    /// backup.
    RestoreOwnPlaylist,
    // Windows / settings
    SetHotkey { action: HotkeyAction, binding: Option<String> },
    SetLaunchFullscreen { enabled: bool },
    SetShowLock { enabled: bool },
    SetPreviewEnabled { enabled: bool },
    SetHints { enabled: bool },
    SetQuickStartSeen { seen: bool },
    DismissAlert { key: String },
    LaunchOutput,
    ToggleFullscreen,
    SelectMonitor { index: Option<usize> },
    /// Stretch the output across these displays (by list position) as one
    /// canvas; fewer than two clears span mode.
    SetSpan { indexes: Vec<usize> },
    /// Flash a big number on every display.
    IdentifyDisplays,
    ApplyNetwork { iface: Option<String>, port: u16 },
    RefreshSystem,
    OpenWebControl,
    OpenWebOutput,
    OpenHelp,
    OpenLogs,
    /// The control window was asked to close while a clip is loaded.
    RequestQuit,
    ConfirmQuit,
    CancelQuit,
    CheckUpdate,
    InstallUpdate,
    // Formats
    /// What the media engine in the control window can play (live test).
    SetFormats { formats: serde_json::Value },
    /// Write a new file for a clip and point the clip at it: "remux"
    /// rewraps into an MP4 without touching the picture, "transcode"
    /// re-encodes to H.264 with a keyframe every second, "trim" re-encodes
    /// only the Mark In → Mark Out range (a seamless loop).
    ConvertClip { id: String, mode: String },
    CancelConvert,
    /// The media engine's own finding for a clip (decoded picture size),
    /// from the hidden probe in the control window.
    SetClipDecode { id: String, video_width: u32, video_height: u32, has_audio: Option<bool> },
}

/// One clip's layout in a mirrored playlist: content by fingerprint plus
/// every per-clip setting the backup should copy.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncClipMeta {
    pub fp: String,
    /// Original file basename (keeps the extension for mime detection).
    pub file: String,
    #[serde(rename = "loop")]
    pub looping: bool,
    pub in_ms: f64,
    pub out_ms: Option<f64>,
    pub gain: f64,
    pub duration_ms: Option<f64>,
}

/// Where mirrored media lands on a backup deck. Follows the PLAYBACK_STATE
/// override so two dev instances on one machine keep separate caches.
pub fn sync_media_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = if let Ok(p) = std::env::var("PLAYBACK_STATE") {
        std::path::PathBuf::from(p).parent()?.join("sync-media")
    } else {
        app.path_resolver().app_data_dir()?.join("sync-media")
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

// ---------------------------------------------------------------------------
// Shared handle
// ---------------------------------------------------------------------------

pub struct Shared {
    pub state: Mutex<AppState>,
    pub tx: broadcast::Sender<String>,
    pub server: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    /// Live channel to the follower deck's websocket, when linked.
    pub sync_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
    /// The follower-client task, so reselecting a backup can replace it.
    pub sync_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    /// Nudges the playlist-mirror worker to reconcile with the backup.
    pub mirror_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>>,
    /// Fingerprint cache keyed by path, invalidated on size/mtime change.
    pub fp_cache: Mutex<std::collections::HashMap<String, (u64, std::time::SystemTime, String)>>,
    /// Every command, from every source, runs through this one queue so two
    /// sent close together are always applied in the order they arrived.
    pub cmd_tx: Mutex<Option<std::sync::mpsc::Sender<(Command, Source)>>>,
    pub save_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    last_take: Mutex<Option<Instant>>,
    /// Backup side: consecutive clock ticks that disagreed with this deck.
    clock_mismatch: Mutex<u32>,
    /// Backup side: bumped to drop the main deck's connection.
    pub sync_in_kick: tokio::sync::watch::Sender<u64>,
    /// Backup side: main decks the operator just declined, and until when.
    pub declined: Mutex<std::collections::HashMap<String, Instant>>,
    /// Main side: smoothed round trip to the backup, in ms.
    pub rtt_ms: Mutex<f64>,
    /// Running ffmpeg conversion, so it can be cancelled.
    /// Set to stop the conversion that is running.
    pub convert_kill: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
}

impl Shared {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        let (kick, _) = tokio::sync::watch::channel(0u64);
        Self {
            state: Mutex::new(AppState::default()),
            tx,
            server: Mutex::new(Vec::new()),
            sync_tx: Mutex::new(None),
            sync_task: Mutex::new(None),
            mirror_tx: Mutex::new(None),
            fp_cache: Mutex::new(std::collections::HashMap::new()),
            cmd_tx: Mutex::new(None),
            save_tx: Mutex::new(None),
            last_take: Mutex::new(None),
            clock_mismatch: Mutex::new(0),
            sync_in_kick: kick,
            declined: Mutex::new(std::collections::HashMap::new()),
            rtt_ms: Mutex::new(0.0),
            convert_kill: Mutex::new(None),
        }
    }

    /// The state, even if some thread panicked while holding it: a poisoned
    /// lock must not take the whole show down with it.
    pub fn st(&self) -> MutexGuard<'_, AppState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Update the mirror status line shown in the sync row.
pub fn set_mirror_status(app: &AppHandle, status: &str) {
    let changed = {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        if st.sync.mirror != status {
            st.sync.mirror = status.to_string();
            true
        } else {
            false
        }
    };
    if changed {
        broadcast(app);
    }
}

fn set_alert_locked(st: &mut AppState, key: &str, alert: Option<(&str, String)>) -> bool {
    let pos = st.alerts.iter().position(|a| a.key == key);
    match (pos, alert) {
        (Some(i), None) => {
            st.alerts.remove(i);
            true
        }
        (None, None) => false,
        (Some(i), Some((level, text))) => {
            if st.alerts[i].text == text && st.alerts[i].level == level {
                false
            } else {
                st.alerts[i].level = level.to_string();
                st.alerts[i].text = text;
                true
            }
        }
        (None, Some((level, text))) => {
            st.alerts.push(Alert { key: key.to_string(), level: level.to_string(), text });
            true
        }
    }
}

/// Raise, replace or clear (None) an alert on the control window.
pub fn set_alert(app: &AppHandle, key: &str, alert: Option<(&str, String)>) {
    if let Some((_, text)) = &alert {
        crate::log::line("alert", &format!("{key}: {text}"));
    }
    let changed = {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        set_alert_locked(&mut st, key, alert)
    };
    if changed {
        broadcast(app);
    }
}

/// Serialize the current state with the playback position brought up to date.
pub fn state_json(app: &AppHandle) -> serde_json::Value {
    let shared = app.state::<Shared>();
    let mut st = shared.st();
    st.transport.rebase();
    serde_json::to_value(&*st).expect("state serialization")
}

pub fn broadcast(app: &AppHandle) {
    let value = state_json(app);
    let shared = app.state::<Shared>();
    let _ = app.emit_all("state", &value);
    let _ = shared.tx.send(value.to_string());
}

/// The native output window opened or closed.
pub fn output_window_changed(app: &AppHandle, open: bool) {
    {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        st.output_open = open;
        let loaded = st.transport.current.is_some();
        let alert = (!open && loaded).then(|| {
            (
                "warn",
                "The output window is closed, so nothing is on screen. TAKE or Launch Output opens it again.".to_string(),
            )
        });
        set_alert_locked(&mut st, "output", alert);
    }
    broadcast(app);
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Queue a command. Everything — the app's own windows, browsers, the
/// control ports, a main deck — goes through one queue and one worker.
pub fn submit(app: &AppHandle, cmd: Command, source: Source) {
    let shared = app.state::<Shared>();
    let leftover = {
        let tx = shared.cmd_tx.lock().unwrap();
        match &*tx {
            Some(tx) => tx.send((cmd, source)).err().map(|e| e.0),
            None => Some((cmd, source)),
        }
    };
    // Before the worker exists (startup) run it right here.
    if let Some((cmd, source)) = leftover {
        apply(app, cmd, source);
    }
}

pub fn dispatch(app: &AppHandle, cmd: Command) {
    submit(app, cmd, Source::Local);
}

pub fn start_dispatcher(app: AppHandle) {
    let (tx, rx) = std::sync::mpsc::channel::<(Command, Source)>();
    *app.state::<Shared>().cmd_tx.lock().unwrap() = Some(tx);
    let _ = std::thread::Builder::new()
        .name("dispatch".into())
        .spawn(move || {
            while let Ok((cmd, source)) = rx.recv() {
                let name = command_name(&cmd);
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    apply(&app, cmd, source)
                }));
                if r.is_err() {
                    crate::log::line("dispatch", &format!("command {name} panicked and was dropped"));
                }
            }
        });
}

fn command_name(cmd: &Command) -> String {
    let s = format!("{cmd:?}");
    s.split(|c: char| c == ' ' || c == '{' || c == '(')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Commands Show Lock swallows: anything that changes what the audience
/// sees other than take / pause / kill, and anything that edits the list.
fn locked_in_show(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::RemoveClip { .. }
            | Command::MoveClip { .. }
            | Command::ClearPlaylist
            | Command::SetClipLoop { .. }
            | Command::Restart
            | Command::Jump { .. }
            | Command::JumpToEnd { .. }
            | Command::Seek { .. }
            | Command::MarkIn
            | Command::MarkOut
            | Command::ClearTrim
            | Command::SetEndMode { .. }
            | Command::SetAspect { .. }
            | Command::SetOutputScale { .. }
            | Command::ToggleFullscreen
            | Command::SelectMonitor { .. }
            | Command::SetSpan { .. }
            | Command::IdentifyDisplays
            | Command::ApplyNetwork { .. }
            | Command::SetFollower { .. }
            | Command::SetHotkey { .. }
            | Command::RestoreOwnPlaylist
            | Command::ConvertClip { .. }
            | Command::InstallUpdate
    )
}

/// Resolve and execute a take. Returns the playlist index of the clip that
/// went to program, for sync forwarding.
fn do_take(st: &mut AppState, requested: Option<String>) -> Option<usize> {
    // An explicitly requested clip only needs to exist (the operator may
    // insist, and the error will surface). With no request, TAKE plays the
    // cued clip — and does nothing when nothing is cued, so a stray Space
    // after the last clip can't put the opener back on screen.
    let target = requested
        .filter(|id| st.clips.iter().any(|c| c.id == *id && !c.missing))
        .or_else(|| {
            st.selected
                .clone()
                .filter(|id| st.clips.iter().any(|c| c.id == *id && playable(c)))
        })?;
    let start = st.clip_in(&target);
    let dur = st.clip(&target).and_then(|c| c.duration_ms).unwrap_or(0.0);
    st.transport.load(Some(target.clone()), true, start, dur);
    if st.selected.as_deref() != Some(target.as_str()) {
        st.selected = Some(target.clone());
    }
    st.advance_selection(&target);
    st.clips.iter().position(|c| c.id == target)
}

/// How a row is named to the backup deck: by content fingerprint when this
/// deck has hashed the file, with the row number as a tie-break.
pub fn clip_ref(shared: &Shared, st: &AppState, index: usize) -> serde_json::Value {
    let fp = st.clips.get(index).and_then(|c| {
        c.fp.clone().or_else(|| {
            shared
                .fp_cache
                .lock()
                .unwrap()
                .get(&c.path)
                .map(|e| e.2.clone())
        })
    });
    serde_json::json!({ "fp": fp, "index": index })
}

fn apply(app: &AppHandle, cmd: Command, source: Source) {
    let from_sync = source == Source::Sync;
    let shared = app.state::<Shared>();
    // Native side effects that must run after the state lock is released.
    let mut launch_output = false;
    let mut restart_server = false;
    let mut restart_sync = false;
    let mut move_display = false;
    let mut open_url: Option<String> = None;
    let mut open_path: Option<std::path::PathBuf> = None;
    let mut browse = false;
    let mut persist = true;
    let mut quiet = false;
    let mut quit = false;
    let mut kick_main = false;
    let mut save_own = false;
    let mut restore_own = false;
    let mut update_check = false;
    let mut update_install = false;
    let mut identify = false;
    let mut probe = false;
    let mut convert: Option<(String, String)> = None;
    let mut cancel_convert = false;
    let mut chase: Option<serde_json::Value> = None;
    // Command to mirror to the backup deck, if one is linked.
    let mut fwd: Option<serde_json::Value> = None;
    // Playlist or clip settings changed: nudge the mirror worker.
    let mut mirror = matches!(
        cmd,
        Command::AddClips { .. }
            | Command::RemoveClip { .. }
            | Command::MoveClip { .. }
            | Command::ClearPlaylist
            | Command::SetClipDuration { .. }
            | Command::SetClipLoop { .. }
            | Command::SetClipGain { .. }
            | Command::MarkIn
            | Command::MarkOut
            | Command::ClearTrim
    );
    let is_refresh = matches!(cmd, Command::RefreshSystem);
    if !matches!(
        cmd,
        Command::MediaStatus { .. }
            | Command::SyncClock { .. }
            | Command::SyncReport { .. }
            | Command::ClientLog { .. }
            | Command::RefreshSystem
            | Command::SetClipDuration { .. }
            | Command::SetClipDecode { .. }
            | Command::SetFormats { .. }
            | Command::SetVolume { .. }
            | Command::SetClipGain { .. }
            | Command::SetOutputScale { .. }
    ) {
        crate::log::line("cmd", &format!("{source:?} {cmd:?}"));
    }

    {
        let mut st = shared.st();
        st.transport.rebase();

        // Closing the app and installing updates belong to the person at
        // the machine, not to a browser on the network.
        if source != Source::Local
            && matches!(
                cmd,
                Command::RequestQuit | Command::ConfirmQuit | Command::InstallUpdate
            )
        {
            return;
        }

        if st.show_lock && !from_sync && locked_in_show(&cmd) {
            st.lock_denied += 1;
            drop(st);
            broadcast(app);
            return;
        }

        match cmd {
            Command::AddClips { paths } => {
                for path in paths {
                    if is_video_path(&path) {
                        st.add_clip(path);
                        probe = true;
                    }
                }
            }
            Command::BrowseFiles => {
                browse = true;
                persist = false;
            }
            Command::RemoveClip { id } => {
                if let Some(i) = st.clips.iter().position(|c| c.id == id) {
                    st.clips.remove(i);
                    if st.selected.as_deref() == Some(id.as_str()) {
                        // Keep the cue on the same list position when possible.
                        st.selected = st
                            .clips
                            .get(i)
                            .or_else(|| st.clips.last())
                            .map(|c| c.id.clone());
                    }
                    if st.transport.current.as_deref() == Some(id.as_str()) {
                        st.transport.load(None, false, 0.0, 0.0);
                    }
                }
            }
            Command::MoveClip { id, to } => {
                if let Some(i) = st.clips.iter().position(|c| c.id == id) {
                    let clip = st.clips.remove(i);
                    let to = to.min(st.clips.len());
                    st.clips.insert(to, clip);
                }
            }
            Command::ClearPlaylist => {
                st.clips.clear();
                st.selected = None;
                st.transport.load(None, false, 0.0, 0.0);
            }
            Command::SelectClip { id } => {
                if let Some(i) = st.clips.iter().position(|c| c.id == id) {
                    st.selected = Some(id);
                    fwd = Some(serde_json::json!({
                        "type": "selectFp", "payload": clip_ref(&shared, &st, i)
                    }));
                }
                persist = false;
            }
            Command::SelectIndex { index } => {
                if let Some(c) = st.clips.get(index) {
                    st.selected = Some(c.id.clone());
                    fwd = Some(serde_json::json!({
                        "type": "selectFp", "payload": clip_ref(&shared, &st, index)
                    }));
                }
                persist = false;
            }
            Command::SelectFp { fp, index } => {
                if let Some(i) = st.resolve_clip(&fp, index) {
                    st.selected = Some(st.clips[i].id.clone());
                    fwd = Some(serde_json::json!({
                        "type": "selectFp", "payload": clip_ref(&shared, &st, i)
                    }));
                }
                persist = false;
            }
            Command::ClearSelection => {
                st.selected = None;
                fwd = Some(serde_json::json!({ "type": "clearSelection" }));
                persist = false;
            }
            Command::SelectDelta { delta } => {
                if !st.clips.is_empty() {
                    let from = st
                        .selected
                        .as_ref()
                        .or(st.transport.current.as_ref())
                        .and_then(|id| st.clips.iter().position(|c| c.id == *id))
                        .map(|i| i as i32)
                        .unwrap_or(if delta > 0 { -1 } else { st.clips.len() as i32 });
                    let i = (from + delta).clamp(0, st.clips.len() as i32 - 1) as usize;
                    st.selected = Some(st.clips[i].id.clone());
                    fwd = Some(serde_json::json!({
                        "type": "selectFp", "payload": clip_ref(&shared, &st, i)
                    }));
                }
                persist = false;
            }
            Command::SetClipDuration { id, duration_ms } => {
                let formats = st.formats.clone();
                if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                    if duration_ms.is_finite() && duration_ms >= 0.0 {
                        c.duration_ms = Some(duration_ms);
                        // Whether it opened is half of the verdict.
                        crate::media::judge(c, &formats);
                    }
                }
            }
            Command::SetClipDecode { id, video_width, video_height, has_audio } => {
                let formats = st.formats.clone();
                if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                    crate::media::apply_decode(c, &formats, video_width, video_height, has_audio);
                }
                mirror = false;
            }
            Command::SetClipLoop { id, enabled } => {
                if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                    c.looping = enabled;
                }
            }
            Command::SetClipGain { id, gain } => {
                if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                    if gain.is_finite() {
                        c.gain = gain.clamp(0.0, 1.0);
                    }
                }
            }
            Command::Take { id } => {
                // Guard "take the cued clip" against a double tap. Explicit
                // takes (double-click a row, GT<n>) name their clip, so a
                // repeat is harmless and they are let through.
                let bounced = id.is_none() && !from_sync && {
                    let mut last = shared.last_take.lock().unwrap();
                    let now = Instant::now();
                    let hit = last.map(|t| now.duration_since(t) < TAKE_GUARD).unwrap_or(false);
                    if !hit {
                        *last = Some(now);
                    }
                    hit
                };
                if !bounced {
                    if let Some(idx) = do_take(&mut st, id) {
                        // Take with no output window open brings one up.
                        launch_output = app.get_window("output").is_none();
                        fwd = Some(serde_json::json!({
                            "type": "takeFp", "payload": clip_ref(&shared, &st, idx)
                        }));
                    }
                }
                persist = false;
            }
            Command::TakeIndex { index } => {
                let id = st.clips.get(index).map(|c| c.id.clone());
                if let Some(idx) = id.and_then(|id| do_take(&mut st, Some(id))) {
                    launch_output = app.get_window("output").is_none();
                    fwd = Some(serde_json::json!({
                        "type": "takeFp", "payload": clip_ref(&shared, &st, idx)
                    }));
                }
                persist = false;
            }
            Command::TakeFp { fp, index } => {
                // With a fingerprint, only that content will do: while the
                // file is still copying over, rolling whatever happens to
                // sit in that row would put the wrong clip on the backup.
                let id = st.resolve_clip(&fp, index).map(|i| st.clips[i].id.clone());
                if let Some(idx) = id.and_then(|id| do_take(&mut st, Some(id))) {
                    launch_output = app.get_window("output").is_none();
                    fwd = Some(serde_json::json!({
                        "type": "takeFp", "payload": clip_ref(&shared, &st, idx)
                    }));
                }
                persist = false;
            }
            Command::PlayPause => {
                if st.transport.current.is_some() {
                    st.transport.playing = !st.transport.playing;
                    st.transport.hold();
                    fwd = Some(serde_json::json!({
                        "type": "setPlaying", "payload": { "playing": st.transport.playing }
                    }));
                }
                persist = false;
            }
            Command::SetPlaying { playing } => {
                if st.transport.current.is_some() {
                    if st.transport.playing != playing {
                        st.transport.playing = playing;
                        st.transport.hold();
                    }
                    fwd = Some(serde_json::json!({
                        "type": "setPlaying", "payload": { "playing": playing }
                    }));
                }
                persist = false;
            }
            Command::Kill => {
                st.transport.load(None, false, 0.0, 0.0);
                fwd = Some(serde_json::json!({ "type": "kill" }));
                persist = false;
            }
            Command::Restart => {
                if let Some(id) = st.transport.current.clone() {
                    let start = st.clip_in(&id);
                    st.transport.seek(start);
                    fwd = Some(serde_json::json!({ "type": "restart" }));
                }
                persist = false;
            }
            Command::Jump { delta_ms } => {
                if st.transport.current.is_some() && delta_ms.is_finite() {
                    let target = st.transport.position_ms + delta_ms;
                    st.transport.seek(target);
                    fwd = Some(serde_json::json!({
                        "type": "jump", "payload": { "deltaMs": delta_ms }
                    }));
                }
                persist = false;
            }
            Command::JumpToEnd { offset_ms } => {
                if let Some(id) = st.transport.current.clone() {
                    if offset_ms.is_finite() {
                        let dur = st.transport.duration_ms;
                        if let Some(c) = st.clip(&id) {
                            let out = c.out_effective(dur);
                            let target = (out - offset_ms.max(0.0)).max(c.in_ms);
                            st.transport.seek(target);
                            fwd = Some(serde_json::json!({
                                "type": "jumpToEnd", "payload": { "offsetMs": offset_ms }
                            }));
                        }
                    }
                }
                persist = false;
            }
            Command::Seek { ms } => {
                if st.transport.current.is_some() && ms.is_finite() {
                    st.transport.seek(ms);
                    fwd = Some(serde_json::json!({
                        "type": "seek", "payload": { "ms": ms }
                    }));
                }
                persist = false;
            }
            Command::MarkIn => {
                let pos = st.transport.position_ms;
                if let Some(id) = st.transport.current.clone() {
                    if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                        c.in_ms = pos.max(0.0);
                        // An in point at or past the out point voids the out.
                        if c.out_ms.map(|o| o <= c.in_ms + 100.0).unwrap_or(false) {
                            c.out_ms = None;
                        }
                    }
                }
            }
            Command::MarkOut => {
                let pos = st.transport.position_ms;
                let mut marked = false;
                if let Some(id) = st.transport.current.clone() {
                    if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                        // Only accept an out point meaningfully after the in.
                        if pos > c.in_ms + 100.0 {
                            c.out_ms = Some(pos);
                            marked = true;
                        }
                    }
                }
                // The out point is "now", so enforcing it at once would end
                // the clip on program. This pass plays on; the mark takes
                // effect from the next load, restart or jump.
                if marked && st.transport.playing {
                    st.transport.ignore_out = true;
                }
            }
            Command::ClearTrim => {
                if let Some(id) = st.transport.current.clone() {
                    if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                        c.in_ms = 0.0;
                        c.out_ms = None;
                    }
                }
            }
            Command::SetEndMode { mode } => {
                st.end_mode = mode;
                if let Ok(m) = serde_json::to_value(mode) {
                    fwd = Some(serde_json::json!({
                        "type": "setEndMode", "payload": { "mode": m }
                    }));
                }
            }
            Command::SetFollower { target } => {
                let target = target.filter(|t| t.parse::<std::net::SocketAddr>().is_ok());
                if st.sync.follower != target {
                    st.sync.follower = target;
                    st.sync.linked = false;
                    st.sync.backup = None;
                    st.sync.mirror = String::new();
                    restart_sync = true;
                }
            }
            Command::SyncPlaylist { clips } => {
                // Only a main deck's sync connection may rewrite the
                // playlist wholesale.
                if from_sync {
                    apply_sync_playlist(app, &mut st, clips);
                    probe = true;
                }
                mirror = false;
            }
            Command::SyncClock {
                fp,
                index,
                position_ms,
                playing,
                latency_ms,
                recv_epoch_ms,
                rolling,
            } => {
                persist = false;
                quiet = true;
                if from_sync && position_ms.is_finite() {
                    let main_at_black = fp.is_none() && index.is_none();
                    let main_clip = st.resolve_clip(&fp, index).map(|i| st.clips[i].id.clone());
                    // The media for the main's clip isn't here yet.
                    let unresolved = !main_at_black && main_clip.is_none();
                    let same_clip = st.transport.current == main_clip;
                    let same_play = st.transport.playing == playing;
                    let mut mismatch = shared.clock_mismatch.lock().unwrap();
                    if unresolved {
                        *mismatch = 0;
                    } else if same_clip && same_play {
                        *mismatch = 0;
                        if main_clip.is_some() {
                            if playing && !rolling {
                                // The main's clip has not started moving yet:
                                // nothing to chase.
                            } else if playing {
                                // The output chases this by nudging its speed.
                                let recv = if recv_epoch_ms > 0.0 { recv_epoch_ms } else { epoch_ms() };
                                chase = Some(serde_json::json!({
                                    "loadSeq": st.transport.load_seq,
                                    "positionMs": position_ms + latency_ms.clamp(0.0, 250.0),
                                    "atEpochMs": recv,
                                }));
                            } else {
                                // Paused: match the main's frame, unless this
                                // deck is already within a few frames of it. A
                                // clip that was moved while paused is slow to
                                // start again (about 130 ms on macOS), so a
                                // needless move here is a late resume.
                                let own = st.transport.position_ms;
                                let dur = st.transport.duration_ms;
                                let at_end = |p: f64| dur > 0.0 && p >= dur - 150.0;
                                if (own - position_ms).abs() > 60.0
                                    && !(at_end(own) && at_end(position_ms))
                                {
                                    crate::log::line(
                                        "sync",
                                        &format!(
                                            "paused {:.0} ms from the main deck's frame: moved to it",
                                            own - position_ms
                                        ),
                                    );
                                    st.transport.seek(position_ms);
                                    quiet = false;
                                }
                            }
                        }
                    } else {
                        *mismatch += 1;
                        if *mismatch >= SYNC_MISMATCH_TICKS {
                            *mismatch = 0;
                            quiet = false;
                            match main_clip {
                                None => st.transport.load(None, false, 0.0, 0.0),
                                Some(id) if !same_clip => {
                                    let dur = st.clip(&id).and_then(|c| c.duration_ms).unwrap_or(0.0);
                                    st.transport.load(Some(id), playing, position_ms, dur);
                                    launch_output = app.get_window("output").is_none();
                                }
                                Some(_) => {
                                    st.transport.playing = playing;
                                    st.transport.hold();
                                    if !playing {
                                        st.transport.seek(position_ms);
                                    }
                                }
                            }
                            crate::log::line("sync", "re-aligned to the main deck");
                        }
                    }
                }
            }
            Command::SyncReport { offset_ms } => {
                let v = offset_ms.filter(|o| o.is_finite()).map(|o| o.round());
                quiet = st.sync.offset_ms == v;
                st.sync.offset_ms = v;
                persist = false;
            }
            Command::OutputNote { text } => {
                let alert = text.map(|t| ("error", t.chars().take(300).collect::<String>()));
                set_alert_locked(&mut st, "output-note", alert);
                persist = false;
            }
            Command::ClientLog { text } => {
                crate::log::line("output", &text);
                persist = false;
                quiet = true;
            }
            Command::AcceptMain => {
                if let Some(m) = st.sync.main.as_mut() {
                    m.accepted = true;
                    let name = m.name.clone();
                    if !st.trusted_mains.contains(&name) {
                        st.trusted_mains.push(name);
                    }
                    // Set this deck's own playlist aside before the mirror
                    // replaces it.
                    save_own = st.clips.iter().any(|c| c.fp.is_none());
                }
            }
            Command::DeclineMain => {
                if let Some(m) = st.sync.main.take() {
                    st.trusted_mains.retain(|n| *n != m.name);
                    shared
                        .declined
                        .lock()
                        .unwrap()
                        .insert(m.name, Instant::now() + Duration::from_secs(60));
                    kick_main = true;
                }
                st.sync.offset_ms = None;
            }
            Command::RestoreOwnPlaylist => {
                restore_own = st.sync.main.is_none();
                persist = false;
            }
            Command::SetAspect { aspect } => st.geometry.aspect = aspect,
            Command::SetOutputScale { scale } => {
                if scale.is_finite() {
                    st.geometry.scale = scale.clamp(0.25, 2.0);
                }
            }
            Command::SetVolume { volume } => {
                if volume.is_finite() {
                    st.transport.volume = volume.clamp(0.0, 1.0);
                }
            }
            Command::SetMuted { enabled } => st.transport.muted = enabled,
            Command::MediaStatus {
                load_seq,
                position_ms,
                duration_ms,
                ended,
                native,
                at_epoch_ms,
                seek_seq,
                error,
            } => {
                // With the native output window open it is the sole timing
                // authority; web outputs are confidence monitors whose
                // reports are ignored, so two clocks can't fight over the
                // position (that ping-pong made the timecodes flicker).
                let authoritative = native || app.get_window("output").is_none();
                // Stale reports from a previous load must not disturb the
                // clip that replaced it. Reports rebase position/duration
                // only — the element pausing to buffer or load must never
                // cancel the operator's play intent (that caused v0.1's
                // "keeps pausing itself" bug).
                if authoritative
                    && load_seq == st.transport.load_seq
                    && st.transport.current.is_some()
                {
                    if let Some(err) = error {
                        // Nothing is rolling: stop the runaway clock and put
                        // the failure where the operator is looking.
                        crate::log::line("media", &format!("output error: {err}"));
                        st.transport.error = Some(err);
                        st.transport.playing = false;
                        st.transport.last = Some(Instant::now());
                    } else {
                        // How long ago the output took this reading.
                        let age_ms = at_epoch_ms
                            .map(|t| (epoch_ms() - t).clamp(0.0, 250.0))
                            .unwrap_or(0.0);
                        // A reading taken before the latest jump was applied
                        // says where the clip was, not where it is.
                        let stale = seek_seq.map(|s| s != st.transport.seek_seq).unwrap_or(false);
                        if position_ms.is_finite() && !stale {
                            let p = position_ms.max(0.0);
                            st.transport.position_ms = p;
                            if st.transport.playing
                                && !st.transport.rolling
                                && p > st.transport.hold_ms + 3.0
                            {
                                st.transport.rolling = true;
                            }
                        }
                        if duration_ms.is_finite() && duration_ms > 0.0 {
                            st.transport.duration_ms = duration_ms;
                            let current = st.transport.current.clone();
                            if let Some(id) = current {
                                if let Some(c) = st.clips.iter_mut().find(|c| c.id == id) {
                                    c.duration_ms = Some(duration_ms);
                                }
                            }
                        }
                        let now = Instant::now();
                        st.transport.last = Some(
                            now.checked_sub(Duration::from_secs_f64(age_ms / 1000.0))
                                .unwrap_or(now),
                        );
                        if ended {
                            apply_end_mode(&mut st);
                        }
                    }
                }
                persist = false;
            }
            Command::SetHotkey { action, binding } => {
                let binding = binding.filter(|b| valid_binding(b));
                // A combo can only drive one action: binding it here steals
                // it from whichever action held it before.
                if let Some(b) = &binding {
                    for other in HOTKEY_ACTIONS {
                        let slot = st.hotkeys.slot_mut(other);
                        if slot.as_deref() == Some(b.as_str()) {
                            *slot = None;
                        }
                    }
                }
                *st.hotkeys.slot_mut(action) = binding;
            }
            Command::SetLaunchFullscreen { enabled } => st.launch_fullscreen = enabled,
            Command::SetShowLock { enabled } => st.show_lock = enabled,
            Command::SetPreviewEnabled { enabled } => st.preview_enabled = enabled,
            Command::SetHints { enabled } => st.hints_enabled = enabled,
            Command::SetQuickStartSeen { seen } => st.quick_start_seen = seen,
            Command::DismissAlert { key } => {
                st.alerts.retain(|a| a.key != key);
                persist = false;
            }
            Command::LaunchOutput => {
                launch_output = true;
                persist = false;
            }
            Command::ToggleFullscreen => {
                if let Some(w) = app.get_window("output") {
                    let fs = w.is_fullscreen().unwrap_or(false);
                    let _ = w.set_fullscreen(!fs);
                }
                persist = false;
            }
            Command::SelectMonitor { index } => {
                st.selected_monitor = index.filter(|i| *i < st.monitors.len());
                st.monitor_key = st.selected_monitor.map(|i| MonitorKey::of(&st.monitors[i]));
                st.span.clear();
                move_display = true;
            }
            Command::SetSpan { indexes } => {
                let keys: Vec<MonitorKey> = indexes
                    .iter()
                    .filter_map(|i| st.monitors.get(*i))
                    .map(MonitorKey::of)
                    .collect();
                st.span = if keys.len() >= 2 { keys } else { Vec::new() };
                move_display = true;
            }
            Command::IdentifyDisplays => {
                identify = true;
                persist = false;
            }
            Command::ApplyNetwork { iface, port } => {
                st.network.iface =
                    iface.filter(|n| st.network.interfaces.iter().any(|i| &i.name == n));
                st.network.port = if port == 0 { DEFAULT_PORT } else { port };
                restart_server = true;
            }
            Command::RefreshSystem => {
                persist = false; // refreshed below, outside the lock
            }
            Command::OpenWebControl => {
                open_url = Some(st.network.control_url.clone());
                persist = false;
            }
            Command::OpenWebOutput => {
                open_url = Some(st.network.output_url.clone());
                persist = false;
            }
            Command::OpenHelp => {
                open_url = Some(format!("http://127.0.0.1:{}/help", st.network.port));
                persist = false;
            }
            Command::OpenLogs => {
                open_path = crate::log::dir();
                persist = false;
            }
            Command::RequestQuit => {
                // Nothing on screen: just go. Otherwise ask first. Asked
                // twice (Cmd+Q, Cmd+Q) is an answer: the question may be
                // hidden under a span that covers the control window.
                if st.transport.current.is_some() && !st.quit_prompt {
                    st.quit_prompt = true;
                } else {
                    quit = true;
                }
                persist = false;
            }
            Command::ConfirmQuit => {
                quit = true;
                persist = false;
            }
            Command::CancelQuit => {
                st.quit_prompt = false;
                persist = false;
            }
            Command::CheckUpdate => {
                update_check = true;
                persist = false;
            }
            Command::InstallUpdate => {
                update_install = true;
                persist = false;
            }
            Command::SetFormats { formats } => {
                st.formats = Some(formats);
                // Verdicts depend on what this machine plays: judge again.
                for c in st.clips.iter_mut() {
                    if let Some(m) = c.media.as_mut() {
                        m.judged = false;
                    }
                }
                probe = true;
                persist = false;
            }
            Command::ConvertClip { id, mode } => {
                let busy = st.convert.as_ref().map(|j| j.status == "running").unwrap_or(false);
                // The clip on program keeps its file until it is off.
                let on_program = st.transport.current.as_deref() == Some(id.as_str());
                if !busy && !on_program && st.clips.iter().any(|c| c.id == id) {
                    convert = Some((id, mode));
                }
                persist = false;
            }
            Command::CancelConvert => {
                cancel_convert = true;
                persist = false;
            }
        }

        // The "output is closed" warning only matters while a clip is loaded.
        if st.transport.current.is_none() {
            set_alert_locked(&mut st, "output", None);
        }
    }

    if quit {
        save_now(app);
        crate::log::line("app", "quit");
        app.exit(0);
        return;
    }
    if is_refresh {
        refresh_system(app);
    }
    if launch_output {
        crate::display::launch(app);
    }
    if move_display {
        crate::display::move_to_target(app);
    }
    if identify {
        crate::display::identify(app);
    }
    if restart_server {
        refresh_network_info(app);
        crate::server::restart(app.clone());
    }
    if restart_sync {
        crate::sync::restart_follower(app.clone());
    }
    if let Some(url) = open_url {
        let _ = open::that(url);
    }
    if let Some(path) = open_path {
        let _ = open::that(path);
    }
    if browse {
        browse_files(app);
    }
    if kick_main {
        shared.sync_in_kick.send_modify(|n| *n += 1);
    }
    if save_own {
        save_own_playlist(app);
    }
    if restore_own {
        restore_own_playlist(app);
    }
    if update_check {
        crate::update::check(app.clone(), true);
    }
    if update_install {
        crate::update::install(app.clone());
    }
    if probe {
        crate::media::probe_pending(app.clone());
    }
    if let Some((id, mode)) = convert {
        crate::media::convert(app.clone(), id, mode);
    }
    if cancel_convert {
        crate::media::cancel_convert(app);
    }
    if let Some(c) = chase {
        let _ = app.emit_to("output", "chase", c);
    }

    // Mirror show commands to the linked backup deck — unless this command
    // itself came from a main deck (a follower never re-forwards).
    if !from_sync {
        if let Some(f) = fwd {
            let tx = shared.sync_tx.lock().unwrap();
            if let Some(tx) = &*tx {
                let _ = tx.send(f.to_string());
            }
        }
        if mirror {
            let tx = shared.mirror_tx.lock().unwrap();
            if let Some(tx) = &*tx {
                let _ = tx.send(());
            }
        }
    }

    if persist {
        save(app);
    }
    if !quiet {
        broadcast(app);
    }
}

/// Set this deck's own playlist aside before a main deck's mirror replaces
/// it, so "Restore my playlist" can bring it back.
fn save_own_playlist(app: &AppHandle) {
    let (Some(live), Some(aside)) = (persist_path(app), own_playlist_path(app)) else { return };
    // The live file may be a save behind; write the current state first.
    save_now(app);
    if std::fs::copy(&live, &aside).is_ok() {
        let shared = app.state::<Shared>();
        shared.st().sync.own_saved = true;
        crate::log::line("sync", "own playlist set aside before becoming a backup");
    }
}

fn restore_own_playlist(app: &AppHandle) {
    let Some(aside) = own_playlist_path(app) else { return };
    let Ok(mut p) = read_persisted(&aside) else {
        set_alert(
            app,
            "restore",
            Some(("error", "The saved copy of this deck's own playlist could not be read.".into())),
        );
        return;
    };
    for clip in &mut p.clips {
        clip.missing = !std::path::Path::new(&clip.path).is_file();
    }
    {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        st.next_clip_id = p
            .clips
            .iter()
            .filter_map(|c| c.id.strip_prefix('c')?.parse::<u64>().ok())
            .max()
            .map(|m| m + 1)
            .unwrap_or(1)
            .max(st.next_clip_id);
        st.selected = p.clips.iter().find(|c| !c.missing).map(|c| c.id.clone());
        st.clips = p.clips;
        st.transport.load(None, false, 0.0, 0.0);
        st.sync.own_saved = false;
    }
    let _ = std::fs::remove_file(&aside);
    crate::log::line("sync", "own playlist restored");
    save(app);
    broadcast(app);
}

/// Rebuild the playlist from a main deck's mirrored layout. Files live in
/// the sync-media cache under "<fp>_<basename>"; clips whose content is
/// already present keep their id (so a playing clip survives a metadata
/// update), and cache files no longer referenced are pruned.
fn apply_sync_playlist(app: &AppHandle, st: &mut AppState, metas: Vec<SyncClipMeta>) {
    let Some(dir) = sync_media_dir(app) else { return };
    let mut new_clips: Vec<Clip> = Vec::with_capacity(metas.len());
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for m in metas {
        // Uploads sanitize names the same way, so this resolves the file
        // the transfer produced.
        let file = sanitize_filename(&m.file);
        let mut path = dir.join(format!("{}_{}", m.fp, file));
        if !path.is_file() {
            // The same content under another name (one file added twice, or
            // renamed on the main deck) is stored once: use that copy.
            let prefix = format!("{}_", m.fp);
            if let Some(other) = std::fs::read_dir(&dir).ok().and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| {
                        p.file_name()
                            .map(|f| f.to_string_lossy().starts_with(&prefix))
                            .unwrap_or(false)
                    })
            }) {
                path = other;
            }
        }
        // The same content can sit in the list twice: each row keeps its
        // own id.
        let existing = st
            .clips
            .iter()
            .find(|c| c.fp.as_deref() == Some(m.fp.as_str()) && !used.contains(&c.id))
            .map(|c| (c.id.clone(), c.duration_ms, c.media.clone()));
        let (id, probed, media) = match existing {
            Some((id, d, media)) => (id, d, media),
            None => {
                let id = format!("c{}", st.next_clip_id);
                st.next_clip_id += 1;
                (id, None, None)
            }
        };
        used.insert(id.clone());
        let missing = !path.is_file();
        new_clips.push(Clip {
            id,
            path: path.to_string_lossy().into_owned(),
            name: std::path::Path::new(&file)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or(file.clone()),
            duration_ms: probed.or(m.duration_ms),
            missing,
            looping: m.looping,
            in_ms: m.in_ms.max(0.0),
            out_ms: m.out_ms.filter(|o| o.is_finite() && *o > 0.0),
            gain: if m.gain.is_finite() { m.gain.clamp(0.0, 1.0) } else { 1.0 },
            fp: Some(m.fp),
            media,
        });
    }

    // Prune cache files the mirrored playlist no longer references.
    let live: std::collections::HashSet<String> = new_clips
        .iter()
        .filter_map(|c| {
            std::path::Path::new(&c.path)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
        })
        .collect();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !live.contains(&name) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    st.clips = new_clips;
    if let Some(sel) = st.selected.clone() {
        if !st.clips.iter().any(|c| c.id == sel) {
            st.selected = None;
        }
    }
    if st.selected.is_none() && st.transport.current.is_none() {
        st.selected = st.clips.iter().find(|c| !c.missing).map(|c| c.id.clone());
    }
    if let Some(cur) = st.transport.current.clone() {
        if !st.clips.iter().any(|c| c.id == cur) {
            st.transport.load(None, false, 0.0, 0.0);
        }
    }
}

/// A file name that is legal on macOS, Windows and Linux alike, so media
/// mirrored from a Mac lands on a Windows backup: basename only, the
/// characters Windows forbids replaced, no trailing dot or space, no
/// reserved device name. Used on both the upload endpoint and playlist
/// application so the two always agree.
pub fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    while cleaned.ends_with('.') || cleaned.ends_with(' ') {
        cleaned.pop();
    }
    let cleaned = cleaned.trim_start().to_string();
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let cleaned = if RESERVED.contains(&stem.as_str()) { format!("_{cleaned}") } else { cleaned };
    // Leave room for the fingerprint prefix inside a 255-byte name.
    let cleaned: String = if cleaned.len() > 180 {
        let ext = std::path::Path::new(&cleaned)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut head: String = cleaned.chars().take(150).collect();
        head.push_str(&ext);
        head
    } else {
        cleaned
    };
    if cleaned.is_empty() { "clip".into() } else { cleaned }
}

/// What happens when the output reports the clip ended (file end or out
/// point). Idempotent against the duplicate `ended` reports that arrive
/// when both a native output and a web output are open.
fn apply_end_mode(st: &mut AppState) {
    let Some(current) = st.transport.current.clone() else { return };

    // A looping clip loops between its in and out points, regardless of the
    // global end mode. (The output normally loops on its own without asking;
    // this is the fallback.)
    if st.clip(&current).map(|c| c.looping).unwrap_or(false) {
        let start = st.clip_in(&current);
        st.transport.seek(start);
        st.transport.playing = true;
        return;
    }

    let hold_at_end = |t: &mut TransportState, out: f64| {
        t.playing = false;
        if out > 0.0 {
            t.position_ms = out;
        }
    };
    let out = st
        .clip(&current)
        .map(|c| c.out_effective(st.transport.duration_ms))
        .unwrap_or(st.transport.duration_ms);

    match st.end_mode {
        EndMode::Hold => hold_at_end(&mut st.transport, out),
        EndMode::Black => st.transport.load(None, false, 0.0, 0.0),
        EndMode::Next | EndMode::CueNext => {
            let play = st.end_mode == EndMode::Next;
            match st.next_after(&current) {
                Some(next) => {
                    let start = st.clip_in(&next);
                    let dur = st.clip(&next).and_then(|c| c.duration_ms).unwrap_or(0.0);
                    st.transport.load(Some(next.clone()), play, start, dur);
                    if st.selected.as_deref() == Some(next.as_str()) {
                        st.selected = st.next_after(&next);
                    }
                }
                // End of the list: hold the last frame.
                None => hold_at_end(&mut st.transport, out),
            }
        }
    }
}

/// Native file picker (non-blocking; the callback dispatches AddClips).
fn browse_files(app: &AppHandle) {
    let app = app.clone();
    tauri::api::dialog::FileDialogBuilder::new()
        .add_filter("Video", VIDEO_EXTENSIONS)
        .pick_files(move |files| {
            if let Some(files) = files {
                let paths = files
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>();
                if !paths.is_empty() {
                    dispatch(&app, Command::AddClips { paths });
                }
            }
        });
}

// ---------------------------------------------------------------------------
// System info (monitors + network interfaces)
// ---------------------------------------------------------------------------

/// Read the connected displays. Returns true when the list changed.
pub fn refresh_monitors(app: &AppHandle) -> bool {
    // Monitor enumeration goes through the event loop; it must not be called
    // from the main thread (it would block on itself).
    let Some(list) = app
        .get_window("control")
        .and_then(|w| w.available_monitors().ok())
    else {
        return false;
    };
    let names = crate::display::friendly_names();
    let monitors: Vec<MonitorInfo> = list
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let (x, y) = (m.position().x, m.position().y);
            let raw = m.name().cloned().unwrap_or_else(|| format!("Display {}", i + 1));
            MonitorInfo {
                name: names
                    .iter()
                    .find(|n| n.x == x && n.y == y)
                    .map(|n| n.name.clone())
                    .unwrap_or(raw),
                width: m.size().width,
                height: m.size().height,
                x,
                y,
                scale: m.scale_factor(),
                primary: x == 0 && y == 0,
            }
        })
        .collect();

    let shared = app.state::<Shared>();
    let mut st = shared.st();
    let changed = st.monitors != monitors;
    st.monitors = monitors;
    // 0.1.x remembered the display by its place in the list; adopt it once.
    if st.monitor_key.is_none() {
        if let Some(i) = st.selected_monitor {
            st.monitor_key = st.monitors.get(i).map(MonitorKey::of);
        }
    }
    st.selected_monitor = st
        .monitor_key
        .as_ref()
        .and_then(|k| resolve_monitor(&st.monitors, k));
    changed
}

pub fn refresh_system(app: &AppHandle) {
    refresh_monitors(app);
    refresh_network_info(app);
}

pub fn refresh_network_info(app: &AppHandle) {
    let mut interfaces: Vec<Iface> = Vec::new();
    if let Ok(list) = local_ip_address::list_afinet_netifas() {
        for (name, ip) in list {
            if ip.is_ipv4() && !ip.is_loopback() {
                interfaces.push(Iface { name, ip: ip.to_string() });
            }
        }
    }
    let shared = app.state::<Shared>();
    let mut st = shared.st();
    if let Some(name) = st.network.iface.clone() {
        if !interfaces.iter().any(|i| i.name == name) {
            st.network.iface = None;
        }
    }
    st.network.ip = st
        .network
        .iface
        .as_ref()
        .and_then(|n| interfaces.iter().find(|i| &i.name == n))
        .or_else(|| interfaces.first())
        .map(|i| i.ip.clone())
        .unwrap_or_else(|| "127.0.0.1".into());
    st.network.interfaces = interfaces;
    st.network.rebuild_urls();
}

/// Backup side: a main deck connected and wants to drive this one. Returns
/// the connection id, or the reason (in words) it was turned away.
pub fn main_connected(
    app: &AppHandle,
    name: String,
    addr: String,
    version: String,
) -> Result<u64, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let shared = app.state::<Shared>();
    {
        let mut declined = shared.declined.lock().unwrap();
        declined.retain(|_, until| *until > Instant::now());
        if declined.contains_key(&name) {
            return Err("the backup deck's operator declined".into());
        }
    }
    let conn = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    {
        let mut st = shared.st();
        if let Some(m) = &st.sync.main {
            if m.name != name {
                return Err(format!("it is already the backup for {}", m.name));
            }
        }
        let accepted = st.trusted_mains.contains(&name);
        let own_version = st.version.clone();
        let alert = (version != own_version).then(|| {
            (
                "warn",
                format!(
                    "The main deck ({name}) runs version {version} and this deck runs {own_version}. Put the same version on both: decks on different versions can miss each other's commands."
                ),
            )
        });
        set_alert_locked(&mut st, "sync-version", alert);
        st.sync.main = Some(MainInfo { name: name.clone(), addr, version, accepted, conn });
        st.sync.offset_ms = None;
    }
    crate::log::line("sync", &format!("main deck {name} connected"));
    broadcast(app);
    Ok(conn)
}

pub fn main_disconnected(app: &AppHandle, conn: u64) {
    {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        if st.sync.main.as_ref().map(|m| m.conn) != Some(conn) {
            return;
        }
        st.sync.main = None;
        st.sync.offset_ms = None;
        set_alert_locked(&mut st, "sync-version", None);
    }
    crate::log::line("sync", "main deck disconnected");
    broadcast(app);
}
