// Mirrors the serde model in src-tauri/src/state.rs.

export interface Clip {
  id: string;
  path: string;
  name: string;
  /** null = not yet probed; 0 = unreadable file. */
  durationMs: number | null;
  missing: boolean;
  /** Loop this clip when it ends, overriding the global end mode. */
  loop: boolean;
  /** Trim: playback starts here (Mark In). */
  inMs: number;
  /** Trim: playback ends here (Mark Out); null = play to the file's end. */
  outMs: number | null;
  /** Per-clip audio level, multiplied with the master volume. */
  gain: number;
  /** Content fingerprint; set on clips mirrored from a main deck. */
  fp?: string | null;
  /** What is inside the file and whether this machine can play it. */
  media?: MediaInfo | null;
}

/** Filled in by the formats batch. */
export interface MediaInfo {
  judged: boolean;
}

/**
 * What the output does when the playing clip reaches its end (a clip with
 * its Loop checkbox set loops instead, regardless of this mode).
 */
export type EndMode = "hold" | "black" | "next" | "cueNext";

/** How the output maps video onto the screen. */
export type Aspect = "fit" | "fill" | "stretch" | "r16x9" | "r4x3";

export interface Geometry {
  scale: number;
  aspect: Aspect;
}

export interface TransportState {
  /** Clip loaded in the output, or null = black. */
  current: string | null;
  playing: boolean;
  positionMs: number;
  durationMs: number;
  /** Bumped whenever the output must (re)load media. */
  loadSeq: number;
  /** Bumped to command a seek to seekMs. */
  seekSeq: number;
  seekMs: number;
  volume: number;
  muted: boolean;
  /** Playback failure reported by the output; cleared by the next load. */
  error: string | null;
  /** Where a fresh load starts (the in point, or a backup's join position). */
  startMs: number;
  /** Mark Out was pressed during this pass: don't cut at the out point yet. */
  ignoreOut: boolean;
}

export interface Iface {
  name: string;
  ip: string;
}

export interface Network {
  port: number;
  iface: string | null;
  ip: string;
  interfaces: Iface[];
  controlUrl: string;
  outputUrl: string;
  error: string | null;
}

/** Another PlayBack instance seen on the network (via sync beacons). */
export interface Peer {
  name: string;
  /** "ip:port" of the peer's built-in server. */
  addr: string;
  /** The peer's app version; null for builds before 0.2. */
  version: string | null;
}

/** Main side: what the linked backup deck says about itself. */
export interface BackupInfo {
  version: string;
  accepted: boolean;
  /** Why the backup turned the link down, in words. */
  refused: string | null;
  /** The backup's measured offset from this deck (ms; + = ahead). */
  offsetMs: number | null;
}

/** Backup side: the main deck driving this one. */
export interface MainInfo {
  name: string;
  addr: string;
  version: string;
  accepted: boolean;
}

/** Built-in Simple Sync: main deck mirrors show commands to a backup deck. */
export interface SyncState {
  peers: Peer[];
  follower: string | null;
  linked: boolean;
  /** Playlist mirroring status ("", "scanning…", "uploading 1/3 (40%)", "mirrored"…). */
  mirror: string;
  backup: BackupInfo | null;
  main: MainInfo | null;
  /** Backup side: this deck's measured offset from the main (ms; + = ahead). */
  offsetMs: number | null;
  /** Backup side: this deck's own playlist was set aside and can be restored. */
  ownSaved: boolean;
}

export interface MonitorInfo {
  name: string;
  width: number;
  height: number;
  x: number;
  y: number;
  scale: number;
  /** The display with the menu bar / taskbar (the operator's screen). */
  primary: boolean;
}

export interface MonitorKey {
  name: string;
  width: number;
  height: number;
}

/** Something the operator should know, shown at the top of the control window. */
export interface Alert {
  key: string;
  level: "error" | "warn";
  text: string;
}

export interface UpdateState {
  status: "" | "checking" | "current" | "available" | "installing" | "ready" | "error";
  version: string | null;
  detail: string | null;
}

/** Combo strings from KeyboardEvent.code with modifier prefixes (see hotkeys.ts). */
export interface Hotkeys {
  take: string | null;
  playPause: string | null;
  kill: string | null;
  restart: string | null;
  prevClip: string | null;
  nextClip: string | null;
  jumpBack: string | null;
  jumpFwd: string | null;
  markIn: string | null;
  markOut: string | null;
  launchOutput: string | null;
  toggleFullscreen: string | null;
}

export type HotkeyAction = keyof Hotkeys;

export interface AppState {
  version: string;
  clips: Clip[];
  /** The cued clip: what TAKE plays next. Independent of transport.current. */
  selected: string | null;
  endMode: EndMode;
  geometry: Geometry;
  transport: TransportState;
  hotkeys: Hotkeys;
  /** Open the output window fullscreen as soon as it launches. */
  launchFullscreen: boolean;
  network: Network;
  monitors: MonitorInfo[];
  /** Where the chosen display sits in `monitors` now; null = automatic or not connected. */
  selectedMonitor: number | null;
  /** The display chosen for the output, remembered by what it is. */
  monitorKey: MonitorKey | null;
  /** Displays the output stretches across as one canvas (two or more = span). */
  span: MonitorKey[];
  sync: SyncState;
  /** Show Lock: only take, pause, kill, cueing and audio stay live. */
  showLock: boolean;
  /** Bumped each time the lock swallowed a command. */
  lockDenied: number;
  previewEnabled: boolean;
  hintsEnabled: boolean;
  quickStartSeen: boolean;
  alerts: Alert[];
  /** The operator asked to close the app while a clip is loaded. */
  quitPrompt: boolean;
  update: UpdateState;
  /** The native output window exists. */
  outputOpen: boolean;
  convert: unknown | null;
  formats: unknown | null;
  ffmpeg: boolean;
}

export type Command =
  | { type: "addClips"; payload: { paths: string[] } }
  | { type: "browseFiles" }
  | { type: "removeClip"; payload: { id: string } }
  | { type: "moveClip"; payload: { id: string; to: number } }
  | { type: "clearPlaylist" }
  | { type: "selectClip"; payload: { id: string } }
  | { type: "selectDelta"; payload: { delta: number } }
  | { type: "selectIndex"; payload: { index: number } }
  | { type: "clearSelection" }
  | { type: "setClipDuration"; payload: { id: string; durationMs: number } }
  | { type: "setClipLoop"; payload: { id: string; enabled: boolean } }
  | { type: "setClipGain"; payload: { id: string; gain: number } }
  | { type: "take"; payload: { id: string | null } }
  | { type: "takeIndex"; payload: { index: number } }
  | { type: "setFollower"; payload: { target: string | null } }
  | { type: "playPause" }
  | { type: "setPlaying"; payload: { playing: boolean } }
  | { type: "kill" }
  | { type: "restart" }
  | { type: "jump"; payload: { deltaMs: number } }
  | { type: "jumpToEnd"; payload: { offsetMs: number } }
  | { type: "seek"; payload: { ms: number } }
  | { type: "markIn" }
  | { type: "markOut" }
  | { type: "clearTrim" }
  | { type: "setEndMode"; payload: { mode: EndMode } }
  | { type: "setAspect"; payload: { aspect: Aspect } }
  | { type: "setOutputScale"; payload: { scale: number } }
  | { type: "setVolume"; payload: { volume: number } }
  | { type: "setMuted"; payload: { enabled: boolean } }
  | {
      type: "mediaStatus";
      payload: {
        loadSeq: number;
        positionMs: number;
        durationMs: number;
        ended: boolean;
        /** True when reported by the native output window. */
        native: boolean;
        /** Date.now() when the position was sampled. */
        atEpochMs?: number;
        /** The last commanded jump this output had applied. */
        seekSeq?: number;
        /** Set when the media engine refused the file. */
        error?: string;
      };
    }
  | {
      type: "setHotkey";
      payload: { action: HotkeyAction; binding: string | null };
    }
  | { type: "setLaunchFullscreen"; payload: { enabled: boolean } }
  | { type: "launchOutput" }
  | { type: "toggleFullscreen" }
  | { type: "selectMonitor"; payload: { index: number | null } }
  | { type: "applyNetwork"; payload: { iface: string | null; port: number } }
  | { type: "refreshSystem" }
  | { type: "openWebControl" }
  | { type: "openWebOutput" }
  | { type: "openHelp" }
  | { type: "openLogs" }
  | { type: "syncReport"; payload: { offsetMs: number | null } }
  | { type: "outputNote"; payload: { text: string | null } }
  | { type: "clientLog"; payload: { text: string } }
  | { type: "acceptMain" }
  | { type: "declineMain" }
  | { type: "restoreOwnPlaylist" }
  | { type: "setShowLock"; payload: { enabled: boolean } }
  | { type: "setPreviewEnabled"; payload: { enabled: boolean } }
  | { type: "setHints"; payload: { enabled: boolean } }
  | { type: "setQuickStartSeen"; payload: { seen: boolean } }
  | { type: "dismissAlert"; payload: { key: string } }
  | { type: "setSpan"; payload: { indexes: number[] } }
  | { type: "identifyDisplays" }
  | { type: "requestQuit" }
  | { type: "confirmQuit" }
  | { type: "cancelQuit" }
  | { type: "checkUpdate" }
  | { type: "installUpdate" };
