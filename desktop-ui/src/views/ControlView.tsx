import { useEffect, useRef, useState } from "react";
import {
  clipDurationLabel,
  clipOut,
  clipRuntimeMs,
  formatCountdown,
  formatTime,
  isTrimmed,
  isUnplayable,
  mediaUrl,
  videoGeometryStyle,
} from "../format";
import { comboFromEvent, comboLabel, useHotkeys } from "../hotkeys";
import {
  useDisplayPosition,
  useTicker,
  type Snapshot,
  type Store,
} from "../store";
import { isTauri } from "../transport";
import { AUDIO, CONTAINERS, VIDEO, testFormats } from "../formats";
import { HintLayer, QuickStart } from "../hints";
import type {
  AppState,
  Aspect,
  Clip,
  Command,
  EndMode,
  HotkeyAction,
  MediaInfo,
} from "../types";

type Send = (cmd: Command) => void;

interface ModalRequest {
  title: string;
  body: string;
  confirmLabel: string;
  onConfirm: () => void;
}

export function ControlView({ store }: { store: Store }) {
  const { snap, connected, send } = store;
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [modal, setModal] = useState<ModalRequest | null>(null);
  const [formatsOpen, setFormatsOpen] = useState(false);
  const [tourOpen, setTourOpen] = useState(false);

  // First run on the playback machine: offer the quick start once.
  const firstRun = isTauri && !!snap && !snap.state.quickStartSeen;
  useEffect(() => {
    if (firstRun) setTourOpen(true);
  }, [firstRun]);
  const openTour = () => {
    // The tour points at the transport, which Advanced replaces.
    setAdvancedOpen(false);
    setTourOpen(true);
  };
  const closeTour = () => {
    setTourOpen(false);
    if (snap && !snap.state.quickStartSeen) {
      send({ type: "setQuickStartSeen", payload: { seen: true } });
    }
  };

  // Find out what this machine's player really plays (by playing a built-in
  // sample of each kind) and tell the core. The native window only: a phone
  // on the web remote is a different player.
  const port = snap?.state.network.port;
  useEffect(() => {
    if (!isTauri || !port) return;
    let stale = false;
    testFormats(`http://127.0.0.1:${port}`).then((formats) => {
      if (!stale) send({ type: "setFormats", payload: { formats } });
    });
    return () => {
      stale = true;
    };
  }, [send, port]);

  useTicker(!!snap && snap.state.transport.playing);
  const displayPos = useDisplayPosition(snap);

  // Files dropped anywhere on the control window join the playlist. Only the
  // native window can produce real paths; web remotes use the app to add.
  useEffect(() => {
    if (!isTauri) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    import("@tauri-apps/api/window")
      .then(({ appWindow }) =>
        appWindow.onFileDropEvent((e) => {
          if (e.payload.type === "drop" && e.payload.paths.length) {
            send({ type: "addClips", payload: { paths: e.payload.paths } });
          }
        })
      )
      .then((un) => {
        if (disposed) un();
        else unlisten = un;
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [send]);

  // While a question is on screen, keys answer the question, not the show.
  const pendingMain = !!snap?.state.sync.main && !snap.state.sync.main.accepted;
  const quitPrompt = isTauri && !!snap?.state.quitPrompt;
  const blocked = !!modal || pendingMain || quitPrompt || tourOpen || formatsOpen;
  useHotkeys(snap, send, !blocked);
  useEffect(() => {
    if (!quitPrompt) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.code === "Escape") send({ type: "cancelQuit" });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [quitPrompt, send]);

  if (!snap) {
    return <div className="output-view output-waiting">Connecting…</div>;
  }
  const state = snap.state;
  const onProgram = state.transport.current
    ? state.clips.find((c) => c.id === state.transport.current) ?? null
    : null;

  const confirmClear = () =>
    setModal({
      title: "Clear Playlist",
      body: "This removes every clip from the playlist and cuts the output to black. The files themselves are not touched. Continue?",
      confirmLabel: "Clear Playlist",
      onConfirm: () => send({ type: "clearPlaylist" }),
    });

  return (
    <div className={"control-root" + (state.showLock ? " show-locked" : "")}>
      <AlertsStrip state={state} send={send} />
      <FollowBanner state={state} send={send} />
      <div className="columns">
        <div className="col">
          <div className="col-label">Playlist</div>
          <div className="panel">
            <PlaylistSection
              snap={snap}
              posMs={displayPos}
              send={send}
              onClear={confirmClear}
              onFormats={() => setFormatsOpen(true)}
            />
          </div>
        </div>

        <div className="col">
          <div className="col-label">Output</div>
          <div className="panel">
            <div className="launch-row">
              <button
                className="btn darkred"
                title="Open the program output window; it opens on the selected external display when one is configured"
                onClick={() => send({ type: "launchOutput" })}
              >
                Launch Output
              </button>
              <button
                className="btn darkred"
                title="Toggle the output window between fullscreen and windowed. Does nothing if it isn't open"
                onClick={() => send({ type: "toggleFullscreen" })}
              >
                Toggle Fullscreen
              </button>
              <button
                // Re-keyed each time the lock swallows a command, so it flashes.
                key={"lock" + state.lockDenied}
                className={
                  "btn lock-btn" +
                  (state.showLock ? " on" : "") +
                  (state.lockDenied > 0 && state.showLock ? " denied" : "")
                }
                title={
                  state.showLock
                    ? "Show Lock is ON: only TAKE, Pause, KILL, cueing and audio levels work. Click to unlock"
                    : "Show Lock: during the show, block everything that could change the picture by accident (restart, jumps, trims, removing clips, display and network settings). TAKE, Pause, KILL, cueing and audio keep working"
                }
                onClick={() =>
                  send({ type: "setShowLock", payload: { enabled: !state.showLock } })
                }
              >
                {state.showLock ? "🔒 Show Lock ON" : "🔓 Show Lock"}
              </button>
              <button
                className={"cog-btn" + (advancedOpen ? " selected" : "")}
                title="Open advanced settings: output display, hotkeys, network and remote access"
                onClick={() => setAdvancedOpen((v) => !v)}
              >
                ⚙
              </button>
            </div>
            <SyncRow state={state} send={send} />
            {advancedOpen ? (
              <AdvancedSettings
                state={state}
                send={send}
                onClose={() => setAdvancedOpen(false)}
                setModal={setModal}
              />
            ) : (
              <>
                <NowPlayingSection snap={snap} posMs={displayPos} send={send} />
                <TransportSection snap={snap} send={send} />
                <EndModeSection state={state} send={send} />
                <GeometrySection state={state} send={send} />
                <VolumeSection state={state} send={send} />
              </>
            )}
          </div>
        </div>
      </div>

      <div className="footer">
        <div className="footer-actions">
          <button
            className="btn gray"
            title="Open the user guide in your browser — quick start, hotkeys, remote URLs"
            onClick={() => {
              if (isTauri) send({ type: "openHelp" });
              else window.open("/help", "_blank");
            }}
          >
            Help
          </button>
          <button
            className="btn gray"
            title="A one-minute walk through the window: add clips, open the output, cue, TAKE"
            onClick={openTour}
          >
            Quick Start
          </button>
          <button
            className={"btn gray hints-btn" + (state.hintsEnabled ? " on" : "")}
            title="Hints are the pop-up explanations you get by resting the pointer on a control, like this one. Click to switch them off"
            onClick={() =>
              send({ type: "setHints", payload: { enabled: !state.hintsEnabled } })
            }
          >
            Hints: {state.hintsEnabled ? "On" : "Off"}
          </button>
        </div>
        <div className="wordmark" aria-hidden>
          <span className="wordmark-mono">▶</span>AVPlayback
        </div>
        <div className="server-info">
          Server IP: {state.network.ip}
          <br />
          Version: {state.version}
        </div>
      </div>

      {isTauri && <DurationProber state={state} send={send} />}

      {formatsOpen && <FormatsModal state={state} onClose={() => setFormatsOpen(false)} />}

      <HintLayer enabled={state.hintsEnabled && !tourOpen} />
      {tourOpen && !quitPrompt && !pendingMain && <QuickStart onClose={closeTour} />}

      {!connected && <div className="disconnected-banner">Reconnecting…</div>}

      {quitPrompt && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2>Quit AVPlayback?</h2>
            <p>
              {onProgram ? `“${onProgram.name}” is on the output. ` : ""}
              Quitting closes the output window, so the screen it feeds loses
              the picture.
            </p>
            <div className="modal-actions">
              <button
                className="btn gray"
                autoFocus
                onClick={() => send({ type: "cancelQuit" })}
              >
                Keep Running
              </button>
              <button className="btn red" onClick={() => send({ type: "confirmQuit" })}>
                Quit
              </button>
            </div>
          </div>
        </div>
      )}

      {pendingMain && state.sync.main && (
        <div className="modal-backdrop">
          <div className="modal">
            <h2>Use this deck as a backup?</h2>
            <p>
              <strong>{state.sync.main.name}</strong> (
              {state.sync.main.addr.replace(/:\d+$/, "")}) wants to use this
              deck as its backup. Its playlist replaces the one here, and its
              cues, takes and pauses run here too. This deck's own playlist is
              saved and can be put back afterwards.
            </p>
            <div className="modal-actions">
              <button className="btn gray" onClick={() => send({ type: "declineMain" })}>
                Decline
              </button>
              <button className="btn green" onClick={() => send({ type: "acceptMain" })}>
                Accept
              </button>
            </div>
          </div>
        </div>
      )}

      {modal && (
        <div className="modal-backdrop" onClick={() => setModal(null)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h2>{modal.title}</h2>
            <p>{modal.body}</p>
            <div className="modal-actions">
              <button className="btn gray" onClick={() => setModal(null)}>
                Cancel
              </button>
              <button
                className="btn red"
                onClick={() => {
                  modal.onConfirm();
                  setModal(null);
                }}
              >
                {modal.confirmLabel}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function SectionBar({ children }: { children: React.ReactNode }) {
  return <div className="section-bar">{children}</div>;
}

// ---------------------------------------------------------------------------
// Backup sync (built-in Simple Sync)
// ---------------------------------------------------------------------------

/** "3 ms ahead", "12 ms behind", "level". */
function offsetLabel(ms: number): string {
  const r = Math.round(ms);
  return r === 0 ? "level" : `${Math.abs(r)} ms ${r > 0 ? "ahead" : "behind"}`;
}

/** Messages the operator must not miss: ports in use, failed saves, a closed
 *  output. They sit here, on the control window, never on the program. */
function AlertsStrip({ state, send }: { state: AppState; send: Send }) {
  if (state.alerts.length === 0) return null;
  return (
    <div className="alerts">
      {state.alerts.map((a) => (
        <div key={a.key} className={"alert " + a.level}>
          <span className="alert-text">
            {a.level === "error" ? "⚠ " : ""}
            {a.text}
          </span>
          <button
            className="alert-x"
            title="Hide this message"
            onClick={() => send({ type: "dismissAlert", payload: { key: a.key } })}
          >
            ✕
          </button>
        </div>
      ))}
    </div>
  );
}

/** Backup side: says plainly that another deck is driving this one. */
function FollowBanner({ state, send }: { state: AppState; send: Send }) {
  const m = state.sync.main;
  if (m?.accepted) {
    const off = state.sync.offsetMs;
    return (
      <div className="follow-banner">
        <span>
          <strong>BACKUP</strong> of {m.name}. This deck copies its playlist and
          follows its cues, takes and pauses.
          {off !== null ? ` Rolling ${offsetLabel(off)}.` : ""}
        </span>
        <button
          className="btn gray"
          title="Stop following the main deck. This deck keeps playing whatever it is playing"
          onClick={() => send({ type: "declineMain" })}
        >
          Stop Following
        </button>
      </div>
    );
  }
  if (!m && state.sync.ownSaved) {
    return (
      <div className="follow-banner idle">
        <span>
          This deck was a backup. The playlist it had before is saved.
        </span>
        <button
          className="btn gray"
          title="Replace the playlist copied from the main deck with the one this deck had before"
          onClick={() => send({ type: "restoreOwnPlaylist" })}
        >
          Restore My Playlist
        </button>
      </div>
    );
  }
  return null;
}

/**
 * Always-on main/backup pairing: pick another PlayBack deck seen on the
 * network (or type its address). Once its operator accepts, its playlist
 * becomes a copy of this one and every show command mirrors to it, so main
 * and backup sync-roll. The status says how far apart the two are rolling.
 */
function SyncRow({ state, send }: { state: AppState; send: Send }) {
  const s = state.sync;
  const [manual, setManual] = useState(false);
  const [addr, setAddr] = useState("");
  const followerKnown = !s.follower || s.peers.some((p) => p.addr === s.follower);
  const b = s.backup;

  let dot = "";
  let status = "";
  if (s.follower) {
    if (b?.refused) {
      dot = " refused";
      status = `Not linked: ${b.refused}.`;
    } else if (!s.linked) {
      dot = " searching";
      status = "connecting…";
    } else if (!b?.accepted) {
      dot = " searching";
      status = "waiting for the backup deck's operator to accept";
    } else {
      dot = " linked";
      const busy = s.mirror && s.mirror !== "mirrored";
      status = busy
        ? s.mirror
        : b.offsetMs !== null
        ? `sync-rolling · backup ${offsetLabel(b.offsetMs)}`
        : "linked · playlist mirrored";
    }
  }

  const link = () => {
    const a = addr.trim();
    if (!a) return;
    send({
      type: "setFollower",
      payload: { target: a.includes(":") ? a : `${a}:3100` },
    });
    setManual(false);
    setAddr("");
  };

  return (
    <div className="sync-row">
      <span
        className="sync-label"
        title="Pick a backup PlayBack deck: once its operator accepts, its playlist becomes a copy of this one (media included, pushed over the network) and every show command mirrors to it in real time."
      >
        Backup Sync
      </span>
      {manual ? (
        <>
          <input
            className="sync-addr"
            autoFocus
            placeholder="backup's IP address, e.g. 10.1.10.42"
            value={addr}
            title="The other deck's Server IP (bottom right of its control window). Add :port if it isn't 3100"
            onChange={(e) => setAddr(e.target.value.replace(/[^0-9.:]/g, ""))}
            onKeyDown={(e) => {
              if (e.key === "Enter") link();
              if (e.key === "Escape") setManual(false);
            }}
          />
          <button className="btn blue" onClick={link}>
            Link
          </button>
          <button className="btn gray" onClick={() => setManual(false)}>
            Cancel
          </button>
        </>
      ) : (
        <select
          value={s.follower ?? ""}
          title="PlayBack decks discovered on the network"
          onChange={(e) => {
            if (e.target.value === "__manual") {
              setManual(true);
              return;
            }
            send({
              type: "setFollower",
              payload: { target: e.target.value || null },
            });
          }}
        >
          <option value="">None (solo)</option>
          {s.peers.map((p) => (
            <option key={p.addr} value={p.addr}>
              {p.name} ({p.addr})
              {p.version === state.version
                ? ""
                : p.version
                ? ` · version ${p.version}`
                : " · older version"}
            </option>
          ))}
          {!followerKnown && (
            <option value={s.follower!}>{s.follower} (not seen on the network)</option>
          )}
          <option value="__manual">Type an address…</option>
        </select>
      )}
      <span
        className={"sync-dot" + dot}
        title={
          !s.follower
            ? "No backup selected"
            : dot === " linked"
            ? "Backup linked: playlist mirrored, commands sync-roll"
            : dot === " refused"
            ? "The backup deck turned the link down"
            : "Not linked yet"
        }
      />
      <span className="sync-status" title={status || undefined}>
        {status}
      </span>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Playlist
// ---------------------------------------------------------------------------

/** Sum of the as-played (trimmed) runtimes of a set of clips. */
const totalMs = (clips: Clip[]) =>
  clips.reduce((sum, c) => sum + clipRuntimeMs(c), 0);

/**
 * Time left in the show if it plays through: the rest of the current clip
 * plus every clip after it (or from the cued clip when nothing is loaded).
 */
function remainingMs(snap: Snapshot, posMs: number): number {
  const { clips, transport, selected } = snap.state;
  const anchor = transport.current ?? selected;
  if (!anchor) return totalMs(clips);
  const i = clips.findIndex((c) => c.id === anchor);
  if (i < 0) return totalMs(clips);
  const rest = totalMs(clips.slice(i + 1));
  if (transport.current) {
    const out = clipOut(clips[i], transport.durationMs);
    const left = Math.max(0, out - posMs);
    return left + rest;
  }
  return clipRuntimeMs(clips[i]) + rest;
}

function PlaylistSection({
  snap,
  posMs,
  send,
  onClear,
  onFormats,
}: {
  snap: Snapshot;
  posMs: number;
  send: Send;
  onClear: () => void;
  onFormats: () => void;
}) {
  const state = snap.state;
  const { clips, selected, transport } = state;
  const selIndex = clips.findIndex((c) => c.id === selected);

  const move = (delta: number) => {
    if (selIndex < 0) return;
    const to = selIndex + delta;
    if (to < 0 || to >= clips.length) return;
    send({ type: "moveClip", payload: { id: clips[selIndex].id, to } });
  };

  return (
    <>
      <SectionBar>
        Playlist
        <span className="bar-note">
          {clips.length} {clips.length === 1 ? "clip" : "clips"} · total{" "}
          {formatTime(totalMs(clips))} · remaining{" "}
          {formatCountdown(remainingMs(snap, posMs))}
        </span>
      </SectionBar>

      <div className="clip-list">
        {clips.length === 0 && (
          <div className="clip-list-empty">
            Playlist is empty.
            <br />
            {isTauri
              ? "Drop video files anywhere on this window, or click “Add Files…”."
              : "Add files from the PlayBack app on the playback machine."}
            <br />
            H.264 in an .mp4 or .mov plays everywhere. “Formats” lists the rest.
          </div>
        )}
        {clips.map((clip, i) => {
          const isCurrent = transport.current === clip.id;
          const isSelected = selected === clip.id;
          const unplayable = isUnplayable(clip);
          return (
            <div
              key={clip.id}
              className={
                "clip-row" +
                (isSelected ? " selected" : "") +
                (isCurrent ? " playing" : "") +
                (clip.missing ? " missing" : "") +
                (unplayable ? " unplayable" : "")
              }
              title={
                clip.missing
                  ? `File not found: ${clip.path}`
                  : unplayable
                  ? `${clip.path}\nThis machine can't play this file. Highlight it to see why and what fixes it. Auto-advance skips it.`
                  : `${clip.path}\nClick to cue · double-click to TAKE`
              }
              onClick={() => send({ type: "selectClip", payload: { id: clip.id } })}
              onDoubleClick={() => {
                if (!clip.missing) send({ type: "take", payload: { id: clip.id } });
              }}
            >
              <span className="clip-index">{i + 1}</span>
              <span className="clip-marker">
                {isCurrent ? (transport.playing ? "▶" : "❚❚") : isSelected ? "●" : ""}
              </span>
              <span className="clip-name">{clip.name}</span>
              <label
                className="clip-loop"
                title="Loop this clip when it ends (overrides the end mode)"
                onClick={(e) => e.stopPropagation()}
                onDoubleClick={(e) => e.stopPropagation()}
              >
                <input
                  type="checkbox"
                  checked={clip.loop}
                  onChange={(e) =>
                    send({
                      type: "setClipLoop",
                      payload: { id: clip.id, enabled: e.target.checked },
                    })
                  }
                />
                ⟳ LOOP
              </label>
              <span
                className="clip-duration"
                title={
                  isTrimmed(clip)
                    ? `Trimmed: in ${formatTime(clip.inMs)} · out ${
                        clip.outMs !== null ? formatTime(clip.outMs) : "end"
                      }`
                    : undefined
                }
              >
                {clipDurationLabel(clip)}
              </span>
            </div>
          );
        })}
      </div>

      <ClipLevelStrip state={state} send={send} />
      <ClipFileStrip state={state} send={send} />
      <ConvertBar state={state} send={send} />

      <div className="playlist-toolbar">
        <button
          className="btn blue"
          disabled={!isTauri}
          title={
            isTauri
              ? "Pick video files to append to the playlist"
              : "Files can only be added from the playback machine"
          }
          onClick={() => send({ type: "browseFiles" })}
        >
          Add Files…
        </button>
        <button
          className="btn gray"
          disabled={selIndex < 0}
          title="Remove the highlighted clip from the playlist"
          onClick={() => {
            if (selected) send({ type: "removeClip", payload: { id: selected } });
          }}
        >
          Remove
        </button>
        <button
          className="btn gray"
          disabled={selIndex <= 0}
          title="Move the highlighted clip up"
          onClick={() => move(-1)}
        >
          ▲
        </button>
        <button
          className="btn gray"
          disabled={selIndex < 0 || selIndex >= clips.length - 1}
          title="Move the highlighted clip down"
          onClick={() => move(1)}
        >
          ▼
        </button>
        <button
          className="btn gray"
          title="Which kinds of video file play on this machine, and what to do with the ones that don't"
          onClick={onFormats}
        >
          Formats
        </button>
        <span className="toolbar-spacer" />
        <button
          className="btn darkred"
          disabled={clips.length === 0}
          title="Remove every clip from the playlist"
          onClick={onClear}
        >
          Clear
        </button>
      </div>
    </>
  );
}

/**
 * Audio level for the highlighted clip, multiplied with the master volume
 * on the output. Lives with the playlist so a clip can be trimmed to level
 * while another one plays.
 */
function ClipLevelStrip({ state, send }: { state: AppState; send: Send }) {
  const clip = state.selected
    ? state.clips.find((c) => c.id === state.selected) ?? null
    : null;
  if (!clip) return null;
  return (
    <div className="clip-level-strip">
      <span className="clip-level-label" title="Audio level for the highlighted clip">
        Clip audio · <strong>{clip.name}</strong>
      </span>
      <input
        type="range"
        min={0}
        max={1}
        step={0.02}
        value={clip.gain}
        title={`Audio level for “${clip.name}” (× master volume)`}
        onChange={(e) =>
          send({
            type: "setClipGain",
            payload: { id: clip.id, gain: Number(e.target.value) },
          })
        }
      />
      <span className="clip-level-value">{Math.round(clip.gain * 100)}%</span>
    </div>
  );
}

/**
 * Invisible probe that fills in playlist durations one clip at a time, by
 * loading each unprobed file's metadata from the media server. Runs only in
 * the native control window so web remotes don't pull media over the LAN.
 */
function DurationProber({ state, send }: { state: AppState; send: Send }) {
  const clip = state.clips.find((c) => c.durationMs === null && !c.missing);
  if (!clip) return null;
  // A converted clip keeps its id and gets a new file: test it afresh.
  return <ProbeOne key={clip.id + "|" + clip.path} state={state} clip={clip} send={send} />;
}

function ProbeOne({ state, clip, send }: { state: AppState; clip: Clip; send: Send }) {
  const reported = useRef(false);
  const done = (durationMs: number) => {
    if (reported.current) return;
    reported.current = true;
    send({ type: "setClipDuration", payload: { id: clip.id, durationMs } });
  };
  // A file the engine neither opens nor refuses would stall the queue.
  useEffect(() => {
    const id = window.setTimeout(() => done(0), 20000);
    return () => window.clearTimeout(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return (
    <video
      style={{ display: "none" }}
      preload="auto"
      muted
      src={mediaUrl(state, clip)}
      // "Loaded data" is the first frame decoded. Metadata alone isn't
      // proof: an engine can describe a file it can't decode, and it lists
      // the sound tracks only at this point.
      onLoadedData={(e) => {
        const v = e.currentTarget;
        const d = v.duration;
        // No picture size means the engine can read the file but not its
        // video (it would play sound over black): that is not playable.
        const hasPicture = v.videoWidth > 0;
        // Where the engine lists a file's sound tracks, an empty list for a
        // file that has sound means the clip would play silent.
        const tracks = (v as unknown as { audioTracks?: { length: number } }).audioTracks;
        send({
          type: "setClipDecode",
          payload: {
            id: clip.id,
            videoWidth: v.videoWidth,
            videoHeight: v.videoHeight,
            hasAudio: tracks ? tracks.length > 0 : null,
          },
        });
        done(Number.isFinite(d) && hasPicture ? d * 1000 : 0);
      }}
      onError={() => done(0)}
    />
  );
}

// ---------------------------------------------------------------------------
// Formats — what's in the highlighted file, converting, the published list
// ---------------------------------------------------------------------------

const VERDICT_LABEL: Record<string, string> = {
  ok: "PLAYS HERE",
  note: "PLAYS, BUT…",
  no: "WON'T PLAY HERE",
  pending: "CHECKING…",
};

/** "MP4 · H.264 1920×1080 · 60 fps · AAC stereo · 48 kHz". */
function fileFacts(m: MediaInfo | null | undefined): string | null {
  if (!m || !m.probed || m.unreadable) return null;
  const parts = [m.container];
  if (m.video) parts.push(`${m.video.label} ${m.video.detail}`.trim());
  parts.push(m.audio ? `${m.audio.label} ${m.audio.detail}`.trim() : "no sound");
  return parts.join(" · ");
}

/**
 * What the highlighted clip's file is and whether this machine plays it. A
 * file that won't play says why here and offers the fix, so nobody has to
 * guess or leave the app to find out.
 */
function ClipFileStrip({ state, send }: { state: AppState; send: Send }) {
  const clip = state.selected
    ? state.clips.find((c) => c.id === state.selected) ?? null
    : null;
  if (!clip || clip.missing) return null;
  const m = clip.media ?? null;
  const verdict =
    m?.verdict || (clip.durationMs === null ? "pending" : isUnplayable(clip) ? "no" : "ok");
  const facts = fileFacts(m);
  const busy = state.convert?.status === "running";
  const onProgram = state.transport.current === clip.id;
  const trimmedLoop = clip.loop && isTrimmed(clip) && verdict !== "no";
  const longGop = verdict !== "no" && !!m?.tip;

  // Why a Convert button is greyed out, in the order someone would fix it.
  const blocked = !state.ffmpeg
    ? "Converting needs ffmpeg, which wasn't found on the playback machine. See Formats."
    : state.showLock
    ? "Show Lock is on. Unlock to convert."
    : onProgram
    ? "This clip is on the output. Kill it or take another clip first."
    : busy
    ? "Another conversion is running."
    : null;
  const convert = (mode: "remux" | "transcode" | "trim") =>
    send({ type: "convertClip", payload: { id: clip.id, mode } });
  const hasActions = (verdict !== "ok" && !!m?.fix) || trimmedLoop || longGop;

  return (
    <div className={"clip-file " + verdict}>
      <div className="clip-file-line">
        <span className="clip-file-badge">
          {verdict === "note"
            ? m?.cutShortS
              ? "FILE IS CUT SHORT"
              : "NO SOUND HERE"
            : VERDICT_LABEL[verdict] ?? verdict}
        </span>
        <span className="clip-file-facts" title={clip.path}>
          {facts ?? (verdict === "pending" ? "Reading the file…" : clip.path.split(/[\\/]/).pop())}
        </span>
      </div>
      {m?.reasons.map((r, i) => (
        <p key={i} className="clip-file-reason">
          {r}
        </p>
      ))}
      {longGop && <p className="clip-file-tip">{m?.tip}</p>}
      {trimmedLoop && (
        <p className="clip-file-tip">
          A trimmed clip can hesitate for a moment each time it loops. A trimmed
          copy holds only the Mark In to Mark Out range, so it loops cleanly.
        </p>
      )}
      {hasActions && (
        <div className="clip-file-actions">
          {verdict !== "ok" && m?.fix === "remux" && (
            <button
              className="btn green"
              disabled={!!blocked}
              title="Writes a new MP4 beside the original with the same picture inside. Takes seconds. The original file is not changed."
              onClick={() => convert("remux")}
            >
              Convert (rewrap, fast)
            </button>
          )}
          {verdict !== "ok" && m?.fix === "transcode" && (
            <button
              className="btn green"
              disabled={!!blocked}
              title="Re-encodes the picture to H.264 in a new MP4 beside the original. Takes a while for long files. The original file is not changed."
              onClick={() => convert("transcode")}
            >
              Convert to H.264
            </button>
          )}
          {trimmedLoop && (
            <button
              className="btn gray"
              disabled={!!blocked}
              title="Writes a new file holding only the trimmed range and points this clip at it. The original file is not changed."
              onClick={() => convert("trim")}
            >
              Make a trimmed copy
            </button>
          )}
          {longGop && (
            <button
              className="btn gray"
              disabled={!!blocked}
              title="Re-encodes to H.264 with a keyframe every second, for fast jumps and a backup deck that catches up quickly. The original file is not changed."
              onClick={() => convert("transcode")}
            >
              Re-encode for fast jumps
            </button>
          )}
          {blocked && <span className="clip-file-blocked">{blocked}</span>}
          {!blocked && state.transport.playing && (
            <span className="clip-file-blocked">
              A clip is playing. Converting works the processor hard: do it
              before the show, not during.
            </span>
          )}
        </div>
      )}
    </div>
  );
}

/** Progress of the running conversion, or the result of the last one. */
function ConvertBar({ state, send }: { state: AppState; send: Send }) {
  const job = state.convert;
  if (!job) return null;
  const what =
    job.mode === "remux" ? "Rewrapping" : job.mode === "trim" ? "Writing a trimmed copy of" : "Re-encoding";
  if (job.status === "running") {
    return (
      <div className="convert-bar">
        <span className="convert-text">
          {what} “{job.name}” · {Math.floor(job.percent)}%
        </span>
        <progress value={job.percent} max={100} />
        <button className="btn gray" onClick={() => send({ type: "cancelConvert" })}>
          Cancel
        </button>
      </div>
    );
  }
  return (
    <div className={"convert-bar " + job.status}>
      <span className="convert-text">
        {job.status === "failed" ? `“${job.name}”: ` : ""}
        {job.message}
      </span>
      <button className="btn gray" onClick={() => send({ type: "cancelConvert" })}>
        OK
      </button>
    </div>
  );
}

/** The published list: what plays everywhere, what plays on this machine. */
function FormatsModal({ state, onClose }: { state: AppState; onClose: () => void }) {
  const f = state.formats;
  const column = (
    title: string,
    names: [string, string, string[]][],
    got: Record<string, boolean> | undefined
  ) => (
    <div className="formats-col">
      <h3>{title}</h3>
      {names.map(([key, label]) => (
        <div key={key} className={"formats-row " + (got?.[key] ? "yes" : "no")}>
          <span className="formats-mark">{got?.[key] ? "✓" : "✕"}</span>
          {label}
        </div>
      ))}
    </div>
  );
  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide" onClick={(e) => e.stopPropagation()}>
        <h2>Formats</h2>
        <div className="formats-safe">
          <strong>Plays on every machine:</strong> H.264 picture with AAC sound
          in an .mp4 or .mov file. When a client asks what to send, ask for
          that.
        </div>
        <h3 className="formats-head">
          What the playback machine plays
          {f ? <span className="formats-engine"> · {f.engine}</span> : null}
        </h3>
        {f ? (
          <div className="formats-grid">
            {column("File types", CONTAINERS, f.containers)}
            {column("Picture", VIDEO, f.video)}
            {column("Sound", AUDIO, f.audio)}
          </div>
        ) : (
          <p className="formats-note">
            Testing… the app is playing a small sample of each kind on the
            playback machine. This takes a few seconds after it starts.
          </p>
        )}
        <p className="formats-note">
          This list is a real test, not a guess: at startup the app plays a
          small sample of each kind on the playback machine and ticks the
          ones that come up. A file whose file type, picture and sound are
          all ticked nearly always plays, and every file is checked again on
          its own when it is added. The list differs from machine to machine
          (ProRes plays on Macs, not on PCs), so check the backup deck's own
          list when the two decks aren't the same kind of machine.
        </p>
        <h3 className="formats-head">Everything else</h3>
        <p className="formats-note">
          Add the file anyway. If it won't play, its row turns amber: highlight
          it and the line under the playlist says why and offers{" "}
          <strong>Convert</strong>. A rewrap (the picture is already a kind
          this machine plays, in a file type it doesn't open) takes seconds
          and loses nothing. A re-encode to H.264 takes longer. Either way the
          new file is written beside the original, the playlist switches to
          it, and the original is not changed.
        </p>
        <p className={"formats-note " + (state.ffmpeg ? "" : "formats-missing")}>
          {state.ffmpeg
            ? "ffmpeg (the converter) is on the playback machine: Convert is available."
            : "ffmpeg (the converter) wasn't found on the playback machine, so the app can say that a file won't play but not why, and can't convert it. Install ffmpeg (Mac: brew install ffmpeg · PC: winget install ffmpeg) and restart AVPlayback."}
        </p>
        <div className="modal-actions">
          <button className="btn gray" autoFocus onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Now playing — big timecodes + progress
// ---------------------------------------------------------------------------

function NowPlayingSection({
  snap,
  posMs,
  send,
}: {
  snap: Snapshot;
  posMs: number;
  send: Send;
}) {
  const state = snap.state;
  const t = state.transport;
  const clip = t.current
    ? state.clips.find((c) => c.id === t.current) ?? null
    : null;
  const pos = posMs;
  // All show timecodes are trim-aware: elapsed/remaining/duration describe
  // the in→out range, not the raw file.
  const inMs = clip?.inMs ?? 0;
  const out = clip ? clipOut(clip, t.durationMs) : 0;
  const durEff = Math.max(0, out - inMs);
  const elapsed = Math.min(Math.max(0, pos - inMs), durEff);
  const remaining = Math.min(Math.max(0, out - pos), durEff);
  const frac = t.durationMs > 0 ? Math.min(1, pos / t.durationMs) : 0;
  const ready = !!clip && out > 0;

  const status = !clip
    ? "BLACK"
    : t.error
    ? "ERROR"
    : t.playing
    ? "PLAYING"
    : pos <= inMs
    ? "CUED"
    : "PAUSED";

  // PlaybackPro-style urgency: amber inside 30s, flashing red inside 10s.
  // The flash beats on the countdown itself — bright the instant the digit
  // ticks, dimmed for the back half of each second — instead of a
  // free-running animation that drifts off-beat.
  const flashOn = remaining % 1000 >= 500;
  const urgency =
    clip && t.playing && ready
      ? remaining <= 10000
        ? " flash-red" + (flashOn ? "" : " flash-off")
        : remaining <= 30000
        ? " amber"
        : ""
      : "";

  return (
    <>
      <SectionBar>
        Now Playing
        <span className="bar-chips">
          {clip?.loop && (
            <span
              className="status-chip loop"
              title="This clip loops when it ends, whatever the end mode"
            >
              ⟳ LOOP
            </span>
          )}
          <span className={"status-chip " + status.toLowerCase()}>{status}</span>
        </span>
      </SectionBar>
      <ControlPreview snap={snap} posMs={posMs} send={send} />
      <div
        className="now-playing-name"
        title={clip ? clip.path : "Output is black — TAKE plays the cued clip"}
      >
        {clip ? clip.name : "—"}
      </div>
      {t.error && clip && (
        <div
          className="now-playing-error"
          title="The output could not play this file. Transcode to H.264 in .mp4/.mov for reliable playback"
        >
          ⚠ Cannot play “{clip.name}” — {t.error}
        </div>
      )}
      <div className="timecodes">
        <div className="timecode-group">
          <span className="timecode-caption">Elapsed</span>
          <span className="timecode" title="Time since the clip's in point">
            {ready ? formatTime(elapsed) : "--:--"}
          </span>
        </div>
        <div className="timecode-group">
          <span className="timecode-caption">Remaining</span>
          <span
            className={"timecode timecode-remaining" + urgency}
            title="Time left until the clip's out point (flips to 10 at exactly 10.0s — call the count on the flips)"
          >
            {ready ? formatCountdown(remaining) : "--:--"}
          </span>
        </div>
        <div className="timecode-group">
          <span className="timecode-caption">Duration</span>
          <span className="timecode" title="As-played length (in point to out point)">
            {ready ? formatTime(durEff) : "--:--"}
          </span>
        </div>
      </div>
      <div
        className={"progress" + (clip && t.durationMs > 0 ? "" : " disabled")}
        title="Click to jump to a point in the clip"
        onClick={(e) => {
          if (!clip || t.durationMs <= 0) return;
          const rect = e.currentTarget.getBoundingClientRect();
          const f = (e.clientX - rect.left) / rect.width;
          send({ type: "seek", payload: { ms: f * t.durationMs } });
        }}
      >
        <div className="progress-fill" style={{ width: `${frac * 100}%` }} />
        {clip && t.durationMs > 0 && inMs > 0 && (
          <div
            className="progress-mark in"
            title={`In point ${formatTime(inMs)}`}
            style={{ left: `${(inMs / t.durationMs) * 100}%` }}
          />
        )}
        {clip && t.durationMs > 0 && clip.outMs !== null && (
          <div
            className="progress-mark out"
            title={`Out point ${formatTime(clip.outMs)}`}
            style={{ left: `${Math.min(100, (clip.outMs / t.durationMs) * 100)}%` }}
          />
        )}
      </div>
    </>
  );
}

/**
 * Preview monitor: a muted local replica of the program output. It free-runs
 * on its own decode clock — constantly chasing the reported position caused
 * a visible seek-stutter — and re-aligns only on load/seek/pause changes or
 * when it has genuinely drifted (>1.5s, checked every 2s).
 */
function ControlPreview({
  snap,
  posMs,
  send,
}: {
  snap: Snapshot;
  posMs: number;
  send: Send;
}) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const state = snap.state;
  const t = state.transport;
  const clip = t.current
    ? state.clips.find((c) => c.id === t.current) ?? null
    : null;
  // A preview is a second decode of the program file. On this machine that
  // is a switch; a remote browser would pull the whole file over the network
  // as well, so remotes show it only when asked to on that device.
  const [remoteOn, setRemoteOn] = useState(
    () => !isTauri && window.localStorage.getItem("avp-remote-preview") === "1"
  );
  const enabled = isTauri ? state.previewEnabled : remoteOn;
  const src = clip && enabled ? mediaUrl(state, clip) : null;
  const playing = t.playing && !!src;

  const posRef = useRef(0);
  posRef.current = posMs;

  // Hard alignment on load and commanded seeks.
  useEffect(() => {
    const v = videoRef.current;
    if (!v || !src) return;
    const sync = () => {
      v.currentTime = posRef.current / 1000;
    };
    if (v.readyState >= 1) sync();
    else v.addEventListener("loadedmetadata", sync, { once: true });
    return () => v.removeEventListener("loadedmetadata", sync);
  }, [src, t.seekSeq, t.loadSeq]);

  useEffect(() => {
    const v = videoRef.current;
    if (!v || !src) return;
    if (playing) {
      v.play().catch(() => {});
    } else {
      v.pause();
      // Land on the frame the output is holding (end of clip, pause point).
      if (v.readyState >= 1) v.currentTime = posRef.current / 1000;
    }
  }, [playing, src, t.seekSeq, t.loadSeq]);

  // Occasional drift correction; otherwise leave the element alone. Never
  // seek a paused element (e.g. autoplay still blocked) — that's pure thrash.
  useEffect(() => {
    if (!src || !playing) return;
    const id = setInterval(() => {
      const v = videoRef.current;
      if (!v) return;
      if (v.paused && !v.ended) v.play().catch(() => {});
      else if (Math.abs(v.currentTime * 1000 - posRef.current) > 1500) {
        v.currentTime = posRef.current / 1000;
      }
    }, 2000);
    return () => clearInterval(id);
  }, [src, playing]);

  return (
    <div className="control-preview" title="Muted preview of the program output">
      {src && (
        <video
          // React doesn't always reflect `muted` as an attribute; set it
          // imperatively too so autoplay heuristics see a muted element.
          ref={(v) => {
            videoRef.current = v;
            if (v) {
              v.muted = true;
              v.defaultMuted = true;
            }
          }}
          src={src}
          style={videoGeometryStyle(state.geometry)}
          muted
          playsInline
          preload="auto"
        />
      )}
      {!enabled && (
        <span className="preview-off">
          {isTauri
            ? "Preview is off"
            : "Preview is off on this device (it streams the whole file here)"}
        </span>
      )}
      <button
        className="preview-badge"
        title={
          enabled
            ? "Preview is on. Click to turn it off (frees a second decode of the playing file)"
            : "Click to turn the preview on"
        }
        onClick={() => {
          if (isTauri) {
            send({ type: "setPreviewEnabled", payload: { enabled: !enabled } });
          } else {
            window.localStorage.setItem("avp-remote-preview", enabled ? "0" : "1");
            setRemoteOn(!enabled);
          }
        }}
      >
        PREVIEW {enabled ? "ON" : "OFF"}
      </button>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

function TransportSection({ snap, send }: { snap: Snapshot; send: Send }) {
  const state = snap.state;
  const t = state.transport;
  const cued = state.selected
    ? state.clips.find((c) => c.id === state.selected) ?? null
    : null;

  return (
    <>
      <div className="cued-row" title="The clip TAKE plays next">
        Cued:{" "}
        <strong>{cued ? cued.name : "— nothing —"}</strong>
      </div>
      <div className="transport-row">
        <button
          className="btn green btn-take"
          disabled={state.clips.length === 0}
          title="Play the cued clip on the output (Space). Opens the output window if it isn't open"
          onClick={() => send({ type: "take", payload: { id: null } })}
        >
          TAKE
        </button>
        <button
          className="btn blue btn-pause"
          disabled={!t.current}
          title="Pause or resume the current clip (P)"
          onClick={() => send({ type: "playPause" })}
        >
          {t.playing ? "Pause" : "Resume"}
        </button>
        <button
          className="btn red btn-kill"
          disabled={!t.current}
          title="Cut the output to black immediately (K)"
          onClick={() => send({ type: "kill" })}
        >
          KILL
        </button>
      </div>
      <div className="transport-row secondary">
        <button
          className="btn gray"
          disabled={!t.current}
          title="Jump back to the clip's in point (R)"
          onClick={() => send({ type: "restart" })}
        >
          ⟲ Restart
        </button>
        {[30, 20, 10].map((s) => (
          <button
            key={s}
            className="btn gray"
            disabled={!t.current}
            title={`Jump to the last ${s} seconds of the clip — rehearse the ending`}
            onClick={() =>
              send({ type: "jumpToEnd", payload: { offsetMs: s * 1000 } })
            }
          >
            Last {s}
          </button>
        ))}
      </div>
      <TrimRow snap={snap} send={send} />
    </>
  );
}

/**
 * In/out points for the loaded clip: play or scrub to the spot, hit Mark In
 * (I) / Mark Out (O). Timecodes, playlist totals and the end-of-clip switch
 * all follow the trim.
 */
function TrimRow({ snap, send }: { snap: Snapshot; send: Send }) {
  const t = snap.state.transport;
  const clip = t.current
    ? snap.state.clips.find((c) => c.id === t.current) ?? null
    : null;
  return (
    <div className="transport-row trim">
      <button
        className="btn gray"
        disabled={!clip}
        title="Set the clip's in point to the current position (I)"
        onClick={() => send({ type: "markIn" })}
      >
        Mark In
      </button>
      <button
        className="btn gray"
        disabled={!clip}
        title="Set the clip's out point to the current position (O)"
        onClick={() => send({ type: "markOut" })}
      >
        Mark Out
      </button>
      <button
        className="btn gray"
        disabled={!clip || !isTrimmed(clip)}
        title="Remove the clip's in and out points"
        onClick={() => send({ type: "clearTrim" })}
      >
        Clear
      </button>
      <span className="trim-readout" title="In and out points of the loaded clip">
        {clip
          ? `In ${formatTime(clip.inMs)} · Out ${
              clip.outMs !== null ? formatTime(clip.outMs) : "end"
            }`
          : "In —:—— · Out —:——"}
      </span>
    </div>
  );
}

// ---------------------------------------------------------------------------
// End-of-clip behavior
// ---------------------------------------------------------------------------

const END_MODES: { mode: EndMode; label: string; title: string }[] = [
  { mode: "hold", label: "Hold", title: "Pause on the last frame of the clip" },
  { mode: "black", label: "Black", title: "Cut to black when the clip ends" },
  { mode: "next", label: "Play Next", title: "Play the next clip in the list immediately" },
  { mode: "cueNext", label: "Cue Next", title: "Load the next clip paused on its first frame" },
];

function EndModeSection({ state, send }: { state: AppState; send: Send }) {
  return (
    <>
      <SectionBar>
        When A Clip Ends
        <span className="bar-note">clips with ⟳ loop instead</span>
      </SectionBar>
      <div className="endmode-row">
        {END_MODES.map(({ mode, label, title }) => (
          <button
            key={mode}
            className={
              "btn blue endmode-btn" + (state.endMode === mode ? " selected" : "")
            }
            title={title}
            onClick={() => send({ type: "setEndMode", payload: { mode } })}
          >
            {label}
          </button>
        ))}
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// Output geometry
// ---------------------------------------------------------------------------

const ASPECTS: { aspect: Aspect; label: string; title: string }[] = [
  { aspect: "fit", label: "Fit", title: "Letterbox/pillarbox, preserving the file's aspect (default)" },
  { aspect: "fill", label: "Fill", title: "Fill the screen, cropping edges" },
  { aspect: "stretch", label: "Stretch", title: "Stretch to the screen's aspect" },
  { aspect: "r16x9", label: "16:9", title: "Force a 16:9 frame, fitted to the screen" },
  { aspect: "r4x3", label: "4:3", title: "Force a 4:3 frame, fitted to the screen" },
];

function GeometrySection({ state, send }: { state: AppState; send: Send }) {
  const g = state.geometry;
  return (
    <>
      <SectionBar>
        Output Geometry
        <span className="bar-note">applies to output and preview</span>
      </SectionBar>
      <div className="geometry-row">
        <select
          value={g.aspect}
          title="How video is mapped onto the output screen"
          onChange={(e) =>
            send({
              type: "setAspect",
              payload: { aspect: e.target.value as Aspect },
            })
          }
        >
          {ASPECTS.map((a) => (
            <option key={a.aspect} value={a.aspect} title={a.title}>
              {a.label}
            </option>
          ))}
        </select>
        <span className="geometry-caption">Scale</span>
        <input
          type="range"
          min={0.25}
          max={2}
          step={0.05}
          value={g.scale}
          title="Scale the video on the output screen"
          onChange={(e) =>
            send({
              type: "setOutputScale",
              payload: { scale: Number(e.target.value) },
            })
          }
        />
        <span className="geometry-value">{Math.round(g.scale * 100)}%</span>
        <button
          className="btn gray"
          disabled={g.scale === 1 && g.aspect === "fit"}
          title="Reset geometry to Fit at 100%"
          onClick={() => {
            send({ type: "setOutputScale", payload: { scale: 1 } });
            send({ type: "setAspect", payload: { aspect: "fit" } });
          }}
        >
          Reset
        </button>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// Volume
// ---------------------------------------------------------------------------

function VolumeSection({ state, send }: { state: AppState; send: Send }) {
  const t = state.transport;
  return (
    <div className="volume-row">
      <span className="volume-caption">Master Volume</span>
      <input
        type="range"
        min={0}
        max={1}
        step={0.02}
        value={t.volume}
        title="Program audio level on the output"
        onChange={(e) =>
          send({ type: "setVolume", payload: { volume: Number(e.target.value) } })
        }
      />
      <span className="volume-value">{Math.round(t.volume * 100)}%</span>
      <button
        className={"btn " + (t.muted ? "red" : "gray")}
        title={t.muted ? "Unmute the output audio" : "Mute the output audio"}
        onClick={() => send({ type: "setMuted", payload: { enabled: !t.muted } })}
      >
        {t.muted ? "Muted" : "Mute"}
      </button>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Advanced settings
// ---------------------------------------------------------------------------

const HOTKEY_ROWS: { action: HotkeyAction; label: string }[] = [
  { action: "take", label: "Take" },
  { action: "playPause", label: "Pause / Resume" },
  { action: "kill", label: "Kill to Black" },
  { action: "restart", label: "Restart Clip" },
  { action: "prevClip", label: "Cue Previous Clip" },
  { action: "nextClip", label: "Cue Next Clip" },
  { action: "jumpBack", label: "Jump Back 10s" },
  { action: "jumpFwd", label: "Jump Forward 10s" },
  { action: "markIn", label: "Mark In Point" },
  { action: "markOut", label: "Mark Out Point" },
  { action: "launchOutput", label: "Launch Output" },
  { action: "toggleFullscreen", label: "Toggle Fullscreen" },
];

function AdvancedSettings({
  state,
  send,
  onClose,
  setModal,
}: {
  state: AppState;
  send: Send;
  onClose: () => void;
  setModal: (m: ModalRequest) => void;
}) {
  const [monitorSel, setMonitorSel] = useState<number>(
    state.selectedMonitor ?? -1
  );
  const [ifaceSel, setIfaceSel] = useState<string>(state.network.iface ?? "");
  const [portText, setPortText] = useState<string>(String(state.network.port));

  // Monitors and network interfaces can change at any time; refresh on open.
  useEffect(() => {
    send({ type: "refreshSystem" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const openUrl = (url: string, cmd: Command) => {
    if (isTauri) send(cmd);
    else window.open(url, "_blank");
  };

  return (
    <div className="advanced">
      <div className="advanced-header">
        <h2>Advanced Settings</h2>
        <button
          className="btn darkred"
          title="Close the advanced settings panel"
          onClick={onClose}
        >
          CLOSE
        </button>
      </div>

      <SectionBar>Output Display</SectionBar>
      <div className="advanced-row">
        <span className="advanced-label">Send the Output To</span>
        <select
          value={monitorSel}
          title="Display the output window opens on. Automatic = the first display that isn't this one"
          onChange={(e) => setMonitorSel(Number(e.target.value))}
        >
          <option value={-1}>Automatic</option>
          {state.monitors.map((m, i) => (
            <option key={i} value={i}>
              {i + 1}. {m.name} ({m.width}×{m.height})
              {m.primary ? " · this screen" : ""}
            </option>
          ))}
        </select>
        <button
          className="btn blue"
          title="Use the selected display; an open output window moves there now"
          onClick={() =>
            send({
              type: "selectMonitor",
              payload: { index: monitorSel < 0 ? null : monitorSel },
            })
          }
        >
          Update
        </button>
        <button
          className="btn gray"
          title="Show each display's number on that display for a few seconds"
          onClick={() => send({ type: "identifyDisplays" })}
        >
          Identify
        </button>
      </div>
      {state.monitorKey && state.selectedMonitor === null && state.span.length < 2 && (
        <div className="advanced-note warn">
          The chosen display “{state.monitorKey.name}” ({state.monitorKey.width}×
          {state.monitorKey.height}) is not connected. The output uses another
          display until it is back.
        </div>
      )}
      <div className="advanced-row">
        <span className="advanced-label">Launch Fullscreen by Default</span>
        <input
          type="checkbox"
          className="advanced-check"
          checked={state.launchFullscreen}
          title="Open the output window fullscreen as soon as it launches (when there is a second display to put it on)"
          onChange={(e) =>
            send({
              type: "setLaunchFullscreen",
              payload: { enabled: e.target.checked },
            })
          }
        />
      </div>
      <SpanRows state={state} send={send} />

      <SectionBar>Hotkeys</SectionBar>
      {HOTKEY_ROWS.map(({ action, label }) => (
        <HotkeyRow
          key={action}
          label={label}
          action={action}
          binding={state.hotkeys[action]}
          send={send}
        />
      ))}

      <SectionBar>Network Configuration</SectionBar>
      <div className="advanced-row">
        <span className="advanced-label">Current Server IP</span>
        <span className="advanced-value">{state.network.ip}</span>
      </div>
      <div className="advanced-row">
        <span className="advanced-label">Select Network Interface</span>
        <select
          value={ifaceSel}
          title="Network interface the web server listens on"
          onChange={(e) => setIfaceSel(e.target.value)}
        >
          <option value="">All interfaces</option>
          {state.network.interfaces.map((i) => (
            <option key={i.name} value={i.name}>
              {i.name} ({i.ip})
            </option>
          ))}
        </select>
      </div>
      <div className="advanced-row">
        <span className="advanced-label">Server Port (Default 3100)</span>
        <input
          className="port-input"
          inputMode="numeric"
          value={portText}
          title="Port used by the web server. Ports below 1024 require administrator rights"
          onChange={(e) =>
            setPortText(e.target.value.replace(/\D/g, "").slice(0, 5))
          }
        />
        <button
          className="btn blue"
          title="Apply the network interface and port; the web server restarts"
          onClick={() =>
            send({
              type: "applyNetwork",
              payload: {
                iface: ifaceSel || null,
                port: Math.min(65535, Number(portText) || 0),
              },
            })
          }
        >
          Update
        </button>
      </div>
      {state.network.error && (
        <div className="network-error">⚠ {state.network.error}</div>
      )}

      <SectionBar>Remote Access</SectionBar>
      <div className="advanced-row remote-buttons">
        <button
          className="btn blue"
          title="Open the control surface in the default web browser"
          onClick={() =>
            openUrl(state.network.controlUrl, { type: "openWebControl" })
          }
        >
          Open Web Control
        </button>
        <button
          className="btn blue"
          title="Open the program output in the default web browser (confidence monitor)"
          onClick={() =>
            openUrl(state.network.outputUrl, { type: "openWebOutput" })
          }
        >
          Open Web Output
        </button>
      </div>
      <div className="advanced-row">
        <span className="advanced-label">Control URL</span>
        <span className="advanced-value">{state.network.controlUrl}</span>
      </div>
      <div className="advanced-row">
        <span className="advanced-label">Output URL</span>
        <span className="advanced-value">{state.network.outputUrl}</span>
      </div>

      <SectionBar>This Machine</SectionBar>
      <UpdateRow state={state} send={send} />
      {isTauri && (
        <div className="advanced-row">
          <span className="advanced-label">Show Log</span>
          <button
            className="btn gray"
            title="Open the folder of dated log files: every command, where it came from, sync link events and errors"
            onClick={() => send({ type: "openLogs" })}
          >
            Open Log Folder
          </button>
        </div>
      )}

      <SectionBar>Other Settings</SectionBar>
      <div className="advanced-row">
        <button
          className="btn blue"
          title="Remove every clip from the playlist"
          onClick={() =>
            setModal({
              title: "Clear Playlist",
              body: "This removes every clip from the playlist and cuts the output to black. Continue?",
              confirmLabel: "Clear Playlist",
              onConfirm: () => send({ type: "clearPlaylist" }),
            })
          }
        >
          Clear Playlist
        </button>
      </div>
    </div>
  );
}

/**
 * One configurable hotkey. Click the binding button, press the new combo
 * (Escape cancels). While recording, the capture-phase listener swallows the
 * event so the global hotkey handler and focused controls never see it.
 */
function HotkeyRow({
  label,
  action,
  binding,
  send,
}: {
  label: string;
  action: HotkeyAction;
  binding: string | null;
  send: Send;
}) {
  const [recording, setRecording] = useState(false);

  useEffect(() => {
    if (!recording) return;
    const handler = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.code === "Escape") {
        setRecording(false);
        return;
      }
      const combo = comboFromEvent(e);
      if (!combo) return; // bare modifier — keep waiting for the full combo
      send({ type: "setHotkey", payload: { action, binding: combo } });
      setRecording(false);
    };
    window.addEventListener("keydown", handler, true);
    return () => window.removeEventListener("keydown", handler, true);
  }, [recording, action, send]);

  return (
    <div className="advanced-row">
      <span className="advanced-label">{label}</span>
      <button
        className={"btn blue hotkey-btn" + (recording ? " recording" : "")}
        title={`Click, then press the key combination for “${label}”. Escape cancels`}
        onClick={() => setRecording((v) => !v)}
        onBlur={() => setRecording(false)}
      >
        {recording ? "Press a key…" : binding ? comboLabel(binding) : "None"}
      </button>
      <button
        className="btn gray"
        disabled={!binding}
        title={`Remove the “${label}” hotkey`}
        onClick={() =>
          send({ type: "setHotkey", payload: { action, binding: null } })
        }
      >
        Clear
      </button>
    </div>
  );
}

/**
 * Span: treat two or more displays as one canvas (an LED wall fed by two
 * outputs of a dock, an adapter or a graphics card). One borderless window
 * covers them all and one decode fills it, so the halves can't drift apart.
 */
function SpanRows({ state, send }: { state: AppState; send: Send }) {
  const inSpan = (i: number) => {
    const m = state.monitors[i];
    return state.span.some(
      (k) => k.name === m.name && k.width === m.width && k.height === m.height
    );
  };
  const [picked, setPicked] = useState<number[]>(() =>
    state.monitors.map((_, i) => i).filter(inSpan)
  );
  const active = state.span.length >= 2;
  const chosen = picked.filter((i) => i < state.monitors.length);
  const ms = chosen.map((i) => state.monitors[i]);
  const w = ms.length
    ? Math.max(...ms.map((m) => m.x + m.width)) - Math.min(...ms.map((m) => m.x))
    : 0;
  const h = ms.length
    ? Math.max(...ms.map((m) => m.y + m.height)) - Math.min(...ms.map((m) => m.y))
    : 0;
  if (state.monitors.length < 2 && !active) return null;
  return (
    <>
      <div className="advanced-row span-row">
        <span
          className="advanced-label"
          title="Stretch the output across several displays as one canvas, for an LED wall or a blend fed by two outputs"
        >
          Span Displays as One Canvas
        </span>
        <span className="span-picks">
          {state.monitors.map((m, i) => (
            <label key={i} title={`${m.name} (${m.width}×${m.height})`}>
              <input
                type="checkbox"
                checked={picked.includes(i)}
                onChange={(e) =>
                  setPicked((p) =>
                    e.target.checked ? [...p, i].sort() : p.filter((x) => x !== i)
                  )
                }
              />
              {i + 1}
            </label>
          ))}
        </span>
        <button
          className="btn blue"
          disabled={chosen.length < 2}
          title="Stretch the output across the ticked displays"
          onClick={() => send({ type: "setSpan", payload: { indexes: chosen } })}
        >
          Span
        </button>
        <button
          className="btn gray"
          disabled={!active}
          title="Go back to one display"
          onClick={() => {
            send({ type: "setSpan", payload: { indexes: [] } });
            setPicked([]);
          }}
        >
          Off
        </button>
      </div>
      {(active || chosen.length >= 2) && (
        <div className="advanced-note">
          {active ? "Spanning now. " : ""}
          Canvas {w}×{h} pixels across {chosen.length} displays. Arrange the
          displays side by side (or stacked) in the system's display settings
          so they line up; Fill or Stretch under Output Geometry makes the
          picture cover the whole canvas.
        </div>
      )}
    </>
  );
}

/** Updates are looked for quietly and only installed when asked. */
function UpdateRow({ state, send }: { state: AppState; send: Send }) {
  const u = state.update;
  const text =
    u.status === "checking"
      ? "Checking…"
      : u.status === "available"
      ? `Version ${u.version} is available. Update every deck of a main/backup pair together, and not on a show day.`
      : u.status === "installing"
      ? "Downloading and installing…"
      : u.status === "ready"
      ? "Installed. Restart AVPlayback to finish."
      : u.status === "current"
      ? `Version ${state.version} is the newest.`
      : u.status === "error"
      ? `Could not check: ${u.detail ?? "no connection"}`
      : `Version ${state.version}`;
  return (
    <div className="advanced-row">
      <span className="advanced-label">Updates</span>
      <span className="advanced-value update-text">{text}</span>
      {isTauri &&
        (u.status === "available" || u.status === "ready" ? (
          <button
            className="btn blue"
            title={
              u.status === "ready"
                ? "Restart the app to run the new version"
                : "Download and install the new version now"
            }
            onClick={() => send({ type: "installUpdate" })}
          >
            {u.status === "ready" ? "Restart Now" : "Install"}
          </button>
        ) : (
          <button
            className="btn gray"
            disabled={u.status === "checking" || u.status === "installing"}
            title="Look for a newer version of AVPlayback"
            onClick={() => send({ type: "checkUpdate" })}
          >
            Check
          </button>
        ))}
    </div>
  );
}
