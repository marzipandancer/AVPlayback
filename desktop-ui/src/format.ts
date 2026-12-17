import type { CSSProperties } from "react";
import { isTauri } from "./transport";
import type { AppState, Clip, Geometry } from "./types";

const pad = (n: number) => String(n).padStart(2, "0");

/**
 * Format a millisecond duration as a timecode: "mm:ss" under an hour,
 * "h:mm:ss" above. Floor semantics — for elapsed time, durations and
 * playlist totals.
 */
export function formatTime(ms: number): string {
  return formatSeconds(Math.max(0, Math.floor(ms / 1000)));
}

/**
 * Countdown semantics (ceiling): the readout flips to "10" at exactly
 * 10.000s remaining, so an operator calling the count on each flip is
 * calling true time — and "0" lands on the actual end, not a second early.
 */
export function formatCountdown(ms: number): string {
  return formatSeconds(Math.max(0, Math.ceil(ms / 1000)));
}

function formatSeconds(total: number): string {
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

export const isTrimmed = (clip: Clip) => clip.inMs > 0 || clip.outMs !== null;

/**
 * Effective end of a clip: its out point, else the live file duration from
 * the transport, else the probed duration.
 */
export function clipOut(clip: Clip, fileDurationMs: number): number {
  if (clip.outMs !== null) return clip.outMs;
  if (fileDurationMs > 0) return fileDurationMs;
  return clip.durationMs ?? 0;
}

/** Runtime of a clip as the show will play it (trim applied). */
export function clipRuntimeMs(clip: Clip): number {
  if (clip.missing || !clip.durationMs) return 0;
  return Math.max(0, (clip.outMs ?? clip.durationMs) - clip.inMs);
}

/** The probe flagged this file as undecodable by the system media engine. */
export const isUnplayable = (clip: Clip) =>
  !clip.missing && clip.durationMs !== null && clip.durationMs <= 0;

/** Duration cell for a clip: probing and unreadable states show placeholders. */
export function clipDurationLabel(clip: Clip): string {
  if (clip.missing) return "missing";
  if (clip.durationMs === null) return "…";
  if (clip.durationMs <= 0) return "⚠ won't play";
  // Plays, with a catch (no sound here, or the file is cut short).
  const flag = clip.media?.verdict === "note" ? "⚠ " : "";
  return flag + (isTrimmed(clip) ? "✂ " : "") + formatTime(clipRuntimeMs(clip));
}

/**
 * Style mapping the video onto its container for the selected geometry.
 * Sizes use container-query units, so the same style works on the output
 * window and the control preview (both containers set container-type).
 */
export function videoGeometryStyle(g: Geometry): CSSProperties {
  const base: CSSProperties =
    g.scale !== 1 ? { transform: `scale(${g.scale})` } : {};
  switch (g.aspect) {
    case "fill":
      return { ...base, width: "100%", height: "100%", objectFit: "cover" };
    case "stretch":
      return { ...base, width: "100%", height: "100%", objectFit: "fill" };
    case "r16x9":
      return {
        ...base,
        width: "min(100cqw, calc(100cqh * 16 / 9))",
        aspectRatio: "16 / 9",
        height: "auto",
        objectFit: "fill",
        margin: "auto",
      };
    case "r4x3":
      return {
        ...base,
        width: "min(100cqw, calc(100cqh * 4 / 3))",
        aspectRatio: "4 / 3",
        height: "auto",
        objectFit: "fill",
        margin: "auto",
      };
    case "fit":
    default:
      return { ...base, width: "100%", height: "100%", objectFit: "contain" };
  }
}

/** Short stable tag for a path, so a clip whose file changes gets a new URL. */
function pathTag(path: string): string {
  let h = 5381;
  for (let i = 0; i < path.length; i++) h = ((h << 5) + h + path.charCodeAt(i)) | 0;
  return (h >>> 0).toString(36);
}

/**
 * URL for streaming a clip. Native windows go straight to the built-in
 * server; web clients use a relative URL on whatever host served them.
 *
 * Native windows always use loopback: on Windows the app origin is
 * https://tauri.localhost (a secure context), and Chromium blocks plain-http
 * media from any host EXCEPT loopback as mixed content. The server listens
 * on loopback whichever network port it is tied to.
 *
 * The URL is the same every time a clip is loaded, so the output can have
 * the cued clip ready before it is taken.
 */
export function mediaUrl(state: AppState, clip: Clip): string {
  const base = isTauri ? `http://127.0.0.1:${state.network.port}` : "";
  return `${base}/media/${clip.id}?r=${pathTag(clip.path)}`;
}
