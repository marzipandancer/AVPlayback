// What this machine's media engine can play, found out the only reliable
// way: by handing it a tiny sample of each kind and seeing whether a frame
// comes up. (Asking the engine is not reliable: macOS answers "yes" for
// .avi, .mpg and .ts and then fails them; Chromium answers "no" for .mov
// and .mkv and then plays them.) The samples are built into the app and
// served by its own server, the same way real media is.
//
// The control window runs the test at startup (the output window is the
// same engine). The core uses the answers to explain why a file won't play
// and to pick the cheapest fix; the Formats panel shows them. Whether one
// particular file plays is still decided by opening that file.

export interface Formats {
  /** "WebKit on macOS", "WebView2 on Windows", … */
  engine: string;
  containers: Record<string, boolean>;
  video: Record<string, boolean>;
  audio: Record<string, boolean>;
}

/** [key, name in the Formats panel, sample files: any one playing counts]. */
type Row = [key: string, label: string, samples: string[]];

export const CONTAINERS: Row[] = [
  ["mp4", ".mp4 / .m4v", ["c-mp4.mp4"]],
  ["mov", ".mov (QuickTime)", ["c-mov.mov"]],
  ["webm", ".webm", ["c-webm.webm", "v-vp9.webm"]],
  ["mkv", ".mkv (Matroska)", ["c-mkv.mkv"]],
  ["avi", ".avi", ["c-avi.avi"]],
  ["wmv", ".wmv / .asf", ["c-wmv.wmv"]],
  ["ts", ".ts / .m2ts / .mts", ["c-ts.ts"]],
  ["mpg", ".mpg / .mpeg", ["c-mpg.mpg"]],
  ["mxf", ".mxf", ["c-mxf.mxf"]],
  ["flv", ".flv", ["c-flv.flv"]],
];

export const VIDEO: Row[] = [
  ["h264", "H.264 (AVC)", ["v-h264.mp4"]],
  ["hevc", "HEVC (H.265)", ["v-hevc.mp4"]],
  ["hevc10", "HEVC (H.265) 10-bit", ["v-hevc10.mp4"]],
  ["prores", "Apple ProRes", ["v-prores.mov"]],
  ["av1", "AV1", ["v-av1.mp4"]],
  ["vp9", "VP9", ["v-vp9.webm"]],
  ["vp8", "VP8", ["v-vp8.webm"]],
  ["h264pro", "H.264 4:2:2 / 10-bit", ["v-h264-422.mp4"]],
  ["mpeg4", "MPEG-4 (DivX / Xvid)", ["v-mpeg4.mp4"]],
  ["mpeg2", "MPEG-2", ["v-mpeg2.mp4"]],
  ["dnxhr", "DNxHD / DNxHR", ["v-dnxhr.mov"]],
  ["mjpeg", "Motion JPEG", ["v-mjpeg.mov"]],
];

export const AUDIO: Row[] = [
  ["aac", "AAC", ["a-aac.m4a"]],
  ["mp3", "MP3", ["a-mp3.mp3"]],
  ["pcm", "PCM (uncompressed)", ["a-pcm.wav"]],
  ["alac", "Apple Lossless", ["a-alac.m4a"]],
  ["flac", "FLAC", ["a-flac.flac"]],
  ["ac3", "Dolby Digital (AC-3)", ["a-ac3.mp4"]],
  ["eac3", "Dolby Digital Plus", ["a-eac3.mp4"]],
  ["dts", "DTS", ["a-dts.mp4"]],
  ["opus", "Opus", ["a-opus.webm"]],
  ["vorbis", "Vorbis", ["a-vorbis.webm"]],
];

/** Does the engine bring up a frame (or, for sound, a track) of this file? */
function plays(url: string, sound: boolean): Promise<boolean> {
  return new Promise((resolve) => {
    const el = document.createElement("video");
    let settled = false;
    const finish = (ok: boolean) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timer);
      el.removeAttribute("src");
      el.load();
      resolve(ok);
    };
    const timer = window.setTimeout(() => finish(false), 6000);
    el.muted = true;
    el.preload = "auto";
    // "loadeddata" means the first frame is decoded, not merely described.
    el.addEventListener("loadeddata", () => {
      if (!sound) return finish(el.videoWidth > 0);
      const tracks = (el as unknown as { audioTracks?: { length: number } }).audioTracks;
      finish(Number.isFinite(el.duration) && el.duration > 0 && (!tracks || tracks.length > 0));
    });
    el.addEventListener("error", () => finish(false));
    el.src = url;
    el.load();
  });
}

/** Play every sample (a few at a time) and report what came up. */
export async function testFormats(base: string): Promise<Formats> {
  const ua = navigator.userAgent;
  const chromium = /Chrome\/|Chromium\/|Edg\//.test(ua);
  const engine = chromium
    ? `WebView2 on ${/Windows/.test(ua) ? "Windows" : "this machine"}`
    : /Macintosh|Mac OS X/.test(ua)
    ? "WebKit on macOS"
    : "WebKitGTK on Linux";

  // Each sample once, however many rows name it.
  const jobs = new Map<string, boolean>();
  for (const [, , samples] of CONTAINERS) for (const f of samples) jobs.set(f, false);
  for (const [, , samples] of VIDEO) for (const f of samples) jobs.set(f, false);
  for (const [, , samples] of AUDIO) for (const f of samples) jobs.set(f, true);
  const queue = [...jobs.entries()];
  const result = new Map<string, boolean>();
  const worker = async () => {
    for (let job = queue.shift(); job; job = queue.shift()) {
      const [file, sound] = job;
      result.set(file, await plays(`${base}/format-samples/${file}`, sound));
    }
  };
  await Promise.all([worker(), worker(), worker(), worker()]);

  const table = (rows: Row[]) =>
    Object.fromEntries(rows.map(([key, , samples]) => [key, samples.some((f) => result.get(f))]));
  return { engine, containers: table(CONTAINERS), video: table(VIDEO), audio: table(AUDIO) };
}
