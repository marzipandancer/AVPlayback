import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { isUnplayable, mediaUrl, videoGeometryStyle } from "../format";
import { useHotkeys } from "../hotkeys";
import { type Store } from "../store";
import { identNumber, isTauri } from "../transport";
import type { AppState } from "../types";

/** What one of the two <video> elements holds. */
interface Slot {
  url: string | null;
  /** Where it was parked on load (the clip's in point, usually). */
  startMs: number;
  /** A frame at the parked position is decoded and can be shown. */
  ready: boolean;
  failed: boolean;
}

const emptySlot = (): Slot => ({ url: null, startMs: 0, ready: false, failed: false });

/** The main deck's playhead, as last heard by a backup deck. */
interface ChaseTarget {
  loadSeq: number;
  positionMs: number;
  /** This machine's clock when the reading arrived. */
  atEpochMs: number;
}

/** Stop this far short of the out point: about a third of a frame at 30 fps. */
const OUT_EDGE_MS = 12;
/** After a take, leave the other player alone this long: unloading one file
 *  and loading the next must not compete with the clip that is starting. */
const STANDBY_SETTLE_MS = 900;
/** A backup this far off gives up nudging and jumps. */
const CHASE_JUMP_MS = 400;
/** Inside this the backup runs at exactly normal speed. */
const CHASE_DEAD_MS = 5;

type VideoWithFrames = HTMLVideoElement & {
  requestVideoFrameCallback?: (
    cb: (now: number, meta: { mediaTime: number }) => void
  ) => number;
  cancelVideoFrameCallback?: (handle: number) => void;
};

/**
 * Full-screen program output: the native output window and the /output web
 * page both render this. Nothing is ever drawn here except picture: errors
 * and status belong on the control window.
 *
 * There are two <video> elements. One is the program: it is the media clock,
 * obeys transport intent from state (load, seek, play/pause) and reports
 * position/duration back with mediaStatus commands. The other stands by with
 * the cued clip already loaded and parked on its first frame, so a TAKE is a
 * cut to a clip that is ready to roll rather than the start of a file load.
 *
 * It never reports play state: intent belongs to the operator, and a
 * buffering or still-loading element must not cancel it.
 */
export function OutputView({ store }: { store: Store }) {
  const { snap, send } = store;
  // The native output window can end up with keyboard focus. Without this
  // the hotkeys were dead until the operator clicked back on the control
  // window. Web outputs (unattended LAN displays) stay inert.
  useHotkeys(snap, send, isTauri);

  const vids = useRef<(VideoWithFrames | null)[]>([null, null]);
  const slots = useRef<Slot[]>([emptySlot(), emptySlot()]);
  /** Which element is the program (the media clock). */
  const prog = useRef(0);
  /** Which element is on screen; null = black. Trails `prog` by the time a
   *  clip that was not pre-loaded takes to produce its first frame. */
  const [shown, setShown] = useState<number | null>(null);
  const shownRef = useRef<number | null>(null);
  const [needsGesture, setNeedsGesture] = useState(false);
  const forcedMute = useRef(false);

  const state = snap?.state ?? null;
  const t = state?.transport ?? null;
  const clip =
    state && t?.current ? state.clips.find((c) => c.id === t.current) ?? null : null;
  const playing = (t?.playing ?? false) && !!clip;
  const loadSeq = t?.loadSeq ?? 0;
  const seekSeq = t?.seekSeq ?? 0;
  const cued =
    state && state.selected && state.selected !== t?.current
      ? state.clips.find((c) => c.id === state.selected) ?? null
      : null;

  // Everything the event handlers and timers need, always current.
  const wrappedSinceMark = useRef(false);
  if (!t?.ignoreOut) wrappedSinceMark.current = false;
  const live = useRef({
    state: null as AppState | null,
    loadSeq: 0,
    playing: false,
    looping: false,
    inMs: 0,
    outMs: null as number | null,
    ignoreOut: false,
  });
  live.current = {
    state,
    loadSeq,
    playing,
    looping: clip?.loop ?? false,
    inMs: clip?.inMs ?? 0,
    outMs: clip?.outMs ?? null,
    ignoreOut: (t?.ignoreOut ?? false) && !wrappedSinceMark.current,
  };

  const show = (i: number | null) => {
    if (shownRef.current === i) return;
    shownRef.current = i;
    setShown(i);
  };

  // Report the program element's real position/duration back to the state
  // core. The loadSeq tag lets the reducer drop reports that raced a clip
  // change; the timestamp lets it discount the time the report spent in
  // transit.
  const lastReport = useRef(0);
  const report = (ended: boolean, error?: string) => {
    const v = vids.current[prog.current];
    if (!v || !slots.current[prog.current].url) return;
    lastReport.current = performance.now();
    send({
      type: "mediaStatus",
      payload: {
        loadSeq: live.current.loadSeq,
        positionMs: v.currentTime * 1000,
        durationMs: Number.isFinite(v.duration) ? v.duration * 1000 : 0,
        ended,
        native: isTauri,
        atEpochMs: Date.now(),
        ...(error ? { error } : {}),
      },
    });
  };

  // --- Element housekeeping -------------------------------------------------

  const loadSlot = (i: number, url: string, startMs: number) => {
    const v = vids.current[i];
    if (!v) return;
    slots.current[i] = { url, startMs, ready: false, failed: false };
    v.loop = false;
    v.playbackRate = 1;
    // Silent until it is the program.
    v.muted = true;
    v.src = url;
    v.load();
  };

  const clearSlot = (i: number) => {
    const v = vids.current[i];
    if (!v || slots.current[i].url === null) return;
    slots.current[i] = emptySlot();
    v.pause();
    v.removeAttribute("src");
    v.load();
  };

  /** Park an already-loaded element somewhere else. */
  const repark = (i: number, startMs: number) => {
    const v = vids.current[i];
    const s = slots.current[i];
    if (!v || Math.abs(s.startMs - startMs) <= 1) return;
    s.startMs = startMs;
    s.ready = false;
    // Before metadata arrives the loadedmetadata handler does the seek.
    if (v.readyState >= 1) v.currentTime = startMs / 1000;
  };

  const markReady = (i: number) => {
    const v = vids.current[i];
    const s = slots.current[i];
    if (!v || !s.url || s.failed || v.seeking || v.readyState < 2) return;
    s.ready = true;
    // The clip that was taken now has a picture: cut to it.
    if (i === prog.current) show(i);
  };

  // --- Out point, loops -----------------------------------------------------

  const lastPos = useRef<number | null>(null);
  const heldAtOut = useRef(false);

  const wrapToIn = (v: HTMLVideoElement) => {
    wrappedSinceMark.current = true;
    lastPos.current = null;
    v.currentTime = live.current.inMs / 1000;
    if (v.paused) v.play().catch(() => {});
    report(false);
  };

  /** Called for every presented frame (and on timeupdate as a fallback). */
  const check = (posMs: number) => {
    const v = vids.current[prog.current];
    const L = live.current;
    if (!v || v.paused || v.seeking) return;
    const prev = lastPos.current;
    lastPos.current = posMs;
    if (L.outMs === null || L.ignoreOut || prev === null) return;
    // Only a playhead that plays *through* the out point ends the clip. An
    // out point that was just marked at (or behind) the playhead must not.
    const edge = L.outMs - OUT_EDGE_MS;
    if (prev < edge && posMs >= edge) {
      if (L.looping) {
        wrapToIn(v);
      } else {
        heldAtOut.current = true;
        v.pause();
        report(true);
      }
    }
  };
  const checkRef = useRef(check);
  checkRef.current = check;
  // (Filled in below; the frame callbacks outlive every render.)
  const logRollRef = useRef<(posMs: number) => void>(() => {});

  // Frame-accurate out points where the engine offers per-frame callbacks.
  // Registered on both elements for life; only the program's are acted on.
  useEffect(() => {
    const stops = [0, 1].map((i) => {
      const v = vids.current[i];
      if (!v?.requestVideoFrameCallback) return () => {};
      let alive = true;
      let handle = 0;
      const cb = (_now: number, meta: { mediaTime: number }) => {
        if (!alive) return;
        if (i === prog.current) {
          const pos = meta.mediaTime * 1000;
          checkRef.current(pos);
          logRollRef.current(pos);
        }
        handle = v.requestVideoFrameCallback!(cb);
      };
      handle = v.requestVideoFrameCallback(cb);
      return () => {
        alive = false;
        v.cancelVideoFrameCallback?.(handle);
      };
    });
    return () => stops.forEach((f) => f());
  }, []);

  // --- Sound hardware kept awake ---------------------------------------------
  //
  // A silent audio context that never stops. Measured on macOS (2026-12-17,
  // M4 Pro, 1080p60 H.264 + AAC): with nothing but <video> elements in the
  // page, the web view asks the sound hardware for a large power-saving
  // buffer, and a clip that has an audio track then takes 300–450 ms to start
  // rolling after a TAKE (the same clip with no audio track: 20 ms). With a
  // context open it takes 115–135 ms, every time, which is what the media
  // engine does on its own. It also keeps the sound output from going idle
  // between clips.
  const audioCtx = useRef<AudioContext | null>(null);
  useEffect(() => {
    const Ctx =
      window.AudioContext ??
      (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!Ctx) return;
    let ctx: AudioContext;
    try {
      ctx = new Ctx();
    } catch {
      return;
    }
    audioCtx.current = ctx;
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    gain.gain.value = 0;
    osc.connect(gain).connect(ctx.destination);
    osc.start();
    // The system can suspend a context (sleep, a change of sound device); a
    // browser holds it until the page has been clicked.
    const wake = () => {
      if (ctx.state !== "running") ctx.resume().catch(() => {});
    };
    wake();
    const id = window.setInterval(wake, 5000);
    return () => {
      window.clearInterval(id);
      audioCtx.current = null;
      ctx.close().catch(() => {});
    };
  }, []);

  // --- Backup deck: chase state (used by the load effect below) -------------

  const chase = useRef<ChaseTarget | null>(null);
  const chaseErr = useRef<number | null>(null);
  const seekLead = useRef(120);
  const seekStarted = useRef<number | null>(null);
  const lastJump = useRef(0);
  const lastOffsetSent = useRef<{ at: number; value: number | null }>({ at: 0, value: null });

  // --- Take timing, for the show log ----------------------------------------
  //
  // How long each take took from the moment this window heard about it to
  // the media clock leaving the start point. Native output only.
  const mark = useRef<{ at: number; how: string; name: string; logged?: boolean } | null>(null);
  const logRoll = (posMs: number) => {
    const m = mark.current;
    const v = vids.current[prog.current];
    if (!m || m.logged || !isTauri || !v || v.paused || v.seeking) return;
    const from = live.current.state?.transport.startMs ?? 0;
    // Not yet moving, or a reading from before the jump back landed.
    if (posMs < from + 5 || posMs > from + 1500) return;
    m.logged = true;
    const took = performance.now() - (posMs - from) - m.at;
    send({
      type: "clientLog",
      payload: {
        text: `"${m.name}" started rolling ${Math.max(0, Math.round(took))} ms after the take (${m.how})`,
      },
    });
  };
  logRollRef.current = logRoll;

  // --- Loads: which clip is the program, which stands by --------------------

  const appliedLoad = useRef(0);
  const appliedSeek = useRef(0);
  const lastLoadAt = useRef(-1e9);
  const standbyTimer = useRef<number | null>(null);
  const [standbyTick, setStandbyTick] = useState(0);
  const curUrl = state && clip ? mediaUrl(state, clip) : null;
  const cuedUsable = !!cued && !cued.missing && !isUnplayable(cued);
  const cuedUrl = state && cued && cuedUsable ? mediaUrl(state, cued) : null;
  const cuedIn = cued?.inMs ?? 0;
  const haveState = !!state;

  useLayoutEffect(() => {
    if (!state || !t) return;

    if (appliedLoad.current !== t.loadSeq) {
      appliedLoad.current = t.loadSeq;
      lastLoadAt.current = performance.now();
      // A new load invalidates seeks commanded against the previous one.
      appliedSeek.current = t.seekSeq;
      lastPos.current = null;
      heldAtOut.current = false;
      chaseErr.current = null;

      if (!curUrl) {
        // Black.
        clearSlot(prog.current);
        show(null);
      } else {
        const p = prog.current;
        const o = 1 - p;
        const pv = vids.current[p];
        const ps = slots.current[p];
        mark.current = { at: performance.now(), how: "", name: clip?.name ?? "" };
        if (pv && ps.url === curUrl && !ps.failed && pv.readyState >= 1) {
          // The clip on program was taken again: jump back in place.
          mark.current.how = "the clip on program, taken again";
          ps.startMs = t.startMs;
          pv.currentTime = t.startMs / 1000;
          if (ps.ready) show(p);
        } else {
          const os = slots.current[o];
          if (os.url === curUrl && !os.failed) {
            // The standby has it parked and ready.
            mark.current.how = os.ready ? "it was cued and ready" : "it was still loading";
            repark(o, t.startMs);
          } else {
            mark.current.how = "it was not cued, so it loaded at the take";
            loadSlot(o, curUrl, t.startMs);
          }
          // The outgoing clip stops now (its sound cuts at the TAKE); its
          // last frame stays up for the moment a clip that was not
          // pre-loaded needs to produce a picture.
          if (pv) {
            pv.pause();
            pv.playbackRate = 1;
          }
          prog.current = o;
          if (slots.current[o].ready) show(o);
        }
      }
    }

    // The element that is not the program stands by with the cued clip —
    // once it is off screen, and not in the moment after a take.
    const sb = 1 - prog.current;
    const settle = STANDBY_SETTLE_MS - (performance.now() - lastLoadAt.current);
    if (settle > 0 && curUrl) {
      if (standbyTimer.current !== null) window.clearTimeout(standbyTimer.current);
      standbyTimer.current = window.setTimeout(() => {
        standbyTimer.current = null;
        setStandbyTick((n) => n + 1);
      }, settle + 10);
    } else if (shownRef.current !== sb) {
      if (cuedUrl) {
        if (slots.current[sb].url !== cuedUrl) loadSlot(sb, cuedUrl, cuedIn);
        else if (!slots.current[sb].failed) repark(sb, cuedIn);
      } else {
        clearSlot(sb);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loadSeq, curUrl, cuedUrl, cuedIn, shown, haveState, standbyTick]);

  useEffect(
    () => () => {
      if (standbyTimer.current !== null) window.clearTimeout(standbyTimer.current);
    },
    []
  );

  // Commanded seeks (restart, rehearsal jumps, progress-bar clicks).
  useEffect(() => {
    const v = vids.current[prog.current];
    if (!v || !t || !curUrl) return;
    if (seekSeq !== appliedSeek.current) {
      appliedSeek.current = seekSeq;
      lastPos.current = null;
      heldAtOut.current = false;
      chaseErr.current = null;
      v.currentTime = t.seekMs / 1000;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seekSeq, curUrl]);

  // Master volume × per-clip gain, on the program only. Declared before the
  // play effect so a taken clip is un-muted before it starts.
  const gain = clip?.gain ?? 1;
  useEffect(() => {
    const p = prog.current;
    const pv = vids.current[p];
    const ov = vids.current[1 - p];
    if (pv) {
      pv.volume = Math.min(1, Math.max(0, (t?.volume ?? 1) * gain));
      pv.muted = (t?.muted ?? false) || forcedMute.current;
    }
    if (ov) ov.muted = true;
  }, [t?.volume, t?.muted, gain, loadSeq, shown]);

  // A clip with no trim loops inside the media engine: no gap, no round
  // trip. Trimmed loops are wrapped by `check`/`onEnded` above.
  const nativeLoop = !!clip && clip.loop && clip.inMs <= 0 && clip.outMs === null;
  useEffect(() => {
    const pv = vids.current[prog.current];
    if (pv) pv.loop = nativeLoop;
  }, [nativeLoop, loadSeq, shown]);

  const tryPlay = (v: HTMLVideoElement) => {
    v.play()
      .then(() => setNeedsGesture(false))
      .catch((e: unknown) => {
        // AbortError = interrupted by a pause or a new load: normal.
        if ((e as { name?: string })?.name !== "NotAllowedError") return;
        if (isTauri) {
          // The engine refuses sound until the window is clicked. Roll the
          // picture anyway and tell the operator on the control window.
          forcedMute.current = true;
          v.muted = true;
          v.play().catch(() => {});
          send({
            type: "outputNote",
            payload: {
              text: "The output is playing without sound: this machine blocks audio until the output window has been clicked once. Click the output window.",
            },
          });
        } else {
          setNeedsGesture(true);
        }
      });
  };

  // Play/pause intent. seekSeq is a dependency so a restart while "playing"
  // starts an ended element again.
  useEffect(() => {
    const v = vids.current[prog.current];
    if (!v || !curUrl) return;
    if (playing) {
      heldAtOut.current = false;
      tryPlay(v);
    } else {
      v.pause();
      if (v.playbackRate !== 1) v.playbackRate = 1;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing, loadSeq, seekSeq, curUrl]);

  // Self-healing backup: if intent is "playing" but the element fell paused
  // (autoplay unblock, buffering), poke it. Progress itself is reported from
  // the timeupdate handler — media-engine events keep firing when macOS naps
  // an occluded window's timers, so this interval must never be the only
  // source of position reports.
  useEffect(() => {
    if (!curUrl || !playing) return;
    const id = setInterval(() => {
      const v = vids.current[prog.current];
      if (v && v.paused && !v.ended && !heldAtOut.current) v.play().catch(() => {});
      if (performance.now() - lastReport.current >= 900) report(false);
    }, 1000);
    return () => clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [curUrl, playing]);

  // --- Backup deck: chase the main's playhead -------------------------------
  //
  // The main deck never waits and is never adjusted. A backup compares its
  // own playhead with the main's several times a second and closes the gap
  // by running a few percent fast or slow, which is invisible; it only jumps
  // when it is far off, aiming ahead by how long its jumps have been taking.

  useEffect(() => {
    if (!isTauri) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listen<ChaseTarget>("chase", (e) => {
      chase.current = e.payload;
    }).then((un) => {
      if (disposed) un();
      else unlisten = un;
    });

    const sendOffset = (value: number | null) => {
      const now = performance.now();
      const last = lastOffsetSent.current;
      const rounded = value === null ? null : Math.round(value);
      if (rounded === last.value || (rounded !== null && now - last.at < 1000)) return;
      lastOffsetSent.current = { at: now, value: rounded };
      send({ type: "syncReport", payload: { offsetMs: rounded } });
    };

    const id = setInterval(() => {
      const c = chase.current;
      const v = vids.current[prog.current];
      const L = live.current;
      const now = Date.now();
      // No main, a main that went quiet, or a reading for another load:
      // run free at normal speed.
      if (!c || !v || c.loadSeq !== L.loadSeq || !L.playing || now - c.atEpochMs > 1500) {
        if (v && v.playbackRate !== 1) v.playbackRate = 1;
        chaseErr.current = null;
        if (c && now - c.atEpochMs > 1500) chase.current = null;
        sendOffset(null);
        return;
      }
      if (v.paused || v.seeking || v.readyState < 3) return;

      const expected = c.positionMs + (now - c.atEpochMs);
      let err = v.currentTime * 1000 - expected;
      // On a loop, "almost a whole clip behind" is really "a little ahead".
      const dur = Number.isFinite(v.duration) ? v.duration * 1000 : 0;
      const loopLen = L.looping ? (L.outMs ?? dur) - L.inMs : 0;
      if (loopLen > 1000) {
        err = ((((err + loopLen / 2) % loopLen) + loopLen) % loopLen) - loopLen / 2;
      }

      const avg =
        chaseErr.current === null ? err : chaseErr.current + 0.4 * (err - chaseErr.current);
      chaseErr.current = avg;

      if (Math.abs(err) > CHASE_JUMP_MS) {
        if (now - lastJump.current < 1500) return;
        lastJump.current = now;
        let target = expected + seekLead.current;
        if (loopLen > 1000) {
          target = L.inMs + ((((target - L.inMs) % loopLen) + loopLen) % loopLen);
        } else if (dur > 0) {
          target = Math.min(target, dur - 100);
        }
        seekStarted.current = performance.now();
        chaseErr.current = null;
        lastPos.current = null;
        v.playbackRate = 1;
        v.currentTime = Math.max(0, target) / 1000;
        return;
      }

      const rate =
        Math.abs(avg) < CHASE_DEAD_MS ? 1 : 1 - Math.max(-0.1, Math.min(0.1, avg / 800));
      const stepped = Math.round(rate * 200) / 200;
      if (v.playbackRate !== stepped) v.playbackRate = stepped;
      sendOffset(avg);
    }, 100);

    return () => {
      disposed = true;
      unlisten?.();
      clearInterval(id);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // --- Render ---------------------------------------------------------------

  const geometry = state ? videoGeometryStyle(state.geometry) : undefined;

  const video = (i: number) => (
    <div className={"output-slot" + (shown === i ? " on" : "")} key={i}>
      <video
        ref={(el) => {
          vids.current[i] = el;
        }}
        className="output-video"
        style={geometry}
        preload="auto"
        playsInline
        onLoadedMetadata={(e) => {
          const s = slots.current[i];
          if (s.startMs > 0) e.currentTarget.currentTime = s.startMs / 1000;
          if (i === prog.current) report(false);
        }}
        onLoadedData={() => markReady(i)}
        onCanPlay={() => markReady(i)}
        onSeeked={() => {
          markReady(i);
          if (i !== prog.current) return;
          if (seekStarted.current !== null) {
            // How long a jump takes on this machine with this file: the
            // next one aims that far ahead.
            const took = performance.now() - seekStarted.current;
            seekStarted.current = null;
            seekLead.current = Math.max(20, Math.min(800, 0.5 * seekLead.current + 0.5 * took));
          }
          lastPos.current = null;
          report(false);
        }}
        onTimeUpdate={(e) => {
          if (i !== prog.current) return;
          logRoll(e.currentTarget.currentTime * 1000);
          check(e.currentTarget.currentTime * 1000);
          // Regular progress reports ride the media engine's own events.
          if (performance.now() - lastReport.current >= 240) report(false);
        }}
        onPlay={() => {
          if (i === prog.current) report(false);
        }}
        onPause={(e) => {
          if (i === prog.current && !e.currentTarget.ended) report(false);
        }}
        onEnded={(e) => {
          if (i !== prog.current) return;
          // A looping clip with an in point wraps here; everything else is
          // the end of the clip, and the state core decides what follows.
          if (live.current.looping) wrapToIn(e.currentTarget);
          else report(true);
        }}
        onError={(e) => {
          const s = slots.current[i];
          if (!s.url) return; // an emptied element, not a failure
          s.failed = true;
          if (i !== prog.current) return;
          // Tell the control window why nothing is rolling; program goes
          // to black, never to an error message.
          show(null);
          const code = e.currentTarget.error?.code;
          report(
            false,
            code === 4
              ? "format not supported by this machine's media engine"
              : code === 3
              ? "decode failed — corrupt file or unsupported codec"
              : code === 2
              ? "file could not be read"
              : "playback error"
          );
        }}
      />
    </div>
  );

  return (
    <div
      className={"output-view" + (isTauri ? " native" : "")}
      onClick={() => {
        // A click is the permission a blocked engine was waiting for.
        audioCtx.current?.resume().catch(() => {});
        if (!forcedMute.current) return;
        forcedMute.current = false;
        const v = vids.current[prog.current];
        if (v) v.muted = live.current.state?.transport.muted ?? false;
        send({ type: "outputNote", payload: { text: null } });
      }}
      onDoubleClick={() => {
        if (isTauri) send({ type: "toggleFullscreen" });
      }}
    >
      {video(0)}
      {video(1)}
      {!isTauri && needsGesture && playing && (
        <button
          className="gesture-overlay"
          onClick={() => {
            vids.current[prog.current]
              ?.play()
              .then(() => setNeedsGesture(false))
              .catch(() => {});
          }}
        >
          Click to start playback
        </button>
      )}
    </div>
  );
}

/**
 * "Identify displays": a small window on each display showing its number in
 * the Output Display list. Closed again by the app after a few seconds.
 */
export function IdentView({ store }: { store: Store }) {
  const n = identNumber();
  const m = store.snap?.state.monitors[n - 1];
  return (
    <div className="ident-view">
      <div className="ident-number">{n}</div>
      {m && (
        <div className="ident-name">
          {m.name}
          <br />
          {m.width}×{m.height}
          {m.primary ? " · main display" : ""}
        </div>
      )}
    </div>
  );
}
