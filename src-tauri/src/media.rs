//! What is inside a media file, whether this machine can play it, and
//! converting it when it can't.
//!
//! Two sources of truth are combined:
//! - **ffprobe** says what the file is (container, picture and sound
//!   formats, how far apart its keyframes are).
//! - **The control window's own test** says whether this machine's media
//!   engine actually decoded a frame of it (`SetClipDuration` 0 = it
//!   didn't) and which kinds of file it plays (`SetFormats`: the result of
//!   playing a built-in sample of each kind, not the engine's own claims,
//!   which are wrong often enough to matter).
//!
//! From the two, each clip gets a verdict in plain words and, when it won't
//! play, the cheapest fix: a rewrap when only the container is the problem
//! (seconds, no quality loss), a re-encode to H.264 when the picture format
//! is.
//!
//! ffmpeg and ffprobe are looked for next to the app (release builds bundle
//! them), then on the PATH and in the usual install folders. Without them
//! the app still says that a file won't play; it can't say why or fix it.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::state::{self, Clip, Shared};

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    /// Name for people: "H.264", "HEVC (H.265) 10-bit", "Dolby Digital Plus".
    pub label: String,
    /// Key into the engine's capability test ("h264", "hevc10", "eac3");
    /// empty for formats no web engine plays.
    pub key: String,
    /// "1920×1080 · 59.94 fps" / "stereo · 48 kHz".
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    /// ffprobe examined the file (false = ffprobe isn't available).
    #[serde(default)]
    pub probed: bool,
    /// ffprobe could not make sense of the file.
    #[serde(default)]
    pub unreadable: bool,
    /// "MP4", "Matroska (.mkv)", …
    #[serde(default)]
    pub container: String,
    /// Key into the engine's capability test ("mp4", "mkv", …).
    #[serde(default)]
    pub container_key: String,
    #[serde(default)]
    pub video: Option<Track>,
    #[serde(default)]
    pub audio: Option<Track>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub fps: f64,
    #[serde(default)]
    pub interlaced: bool,
    /// A picture format the engine nominally plays, in a variant it doesn't
    /// (H.264 4:2:2 or 10-bit from a camera, for instance).
    #[serde(default)]
    pub odd_variant: bool,
    /// Seconds between keyframes over the first stretch of the file.
    #[serde(default)]
    pub gop_s: Option<f64>,
    /// The file ends before its own index says it should: seconds missing.
    #[serde(default)]
    pub cut_short_s: Option<f64>,
    /// The engine's own report on sound: Some(false) = the file has an
    /// audio track the engine doesn't play.
    #[serde(default)]
    pub sound: Option<bool>,
    /// The verdict below is current.
    #[serde(default)]
    pub judged: bool,
    /// "ok" | "note" | "no" | "pending".
    #[serde(default)]
    pub verdict: String,
    /// Plain sentences: why, and what the fix does.
    #[serde(default)]
    pub reasons: Vec<String>,
    /// "remux" | "transcode" | none.
    #[serde(default)]
    pub fix: Option<String>,
    /// Advice that isn't a problem (long gaps between keyframes).
    #[serde(default)]
    pub tip: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertJob {
    pub clip: String,
    pub name: String,
    /// "remux" | "transcode" | "trim".
    pub mode: String,
    /// 0–100.
    pub percent: f64,
    /// "running" | "done" | "failed" | "cancelled".
    pub status: String,
    pub message: Option<String>,
}

// ---------------------------------------------------------------------------
// Finding ffmpeg
// ---------------------------------------------------------------------------

struct Tools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    /// The H.264 encoder this ffmpeg has, best first.
    encoder: Option<&'static str>,
}

static TOOLS: OnceLock<Option<Tools>> = OnceLock::new();

fn find(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs: Vec<PathBuf> = Vec::new();
    // Test aid, and a way out for a machine with a broken bundled copy.
    if let Some(d) = std::env::var_os("PLAYBACK_FFMPEG_DIR") {
        dirs.push(PathBuf::from(d));
    }
    // Bundled with the app: beside the executable (and, on macOS, in the
    // bundle's Resources).
    if let Ok(me) = std::env::current_exe() {
        if let Some(d) = me.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("binaries"));
            dirs.push(d.join("../Resources"));
            dirs.push(d.join("../Resources/binaries"));
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&paths));
    }
    // An app started from the Finder or the Dock gets a bare PATH.
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"] {
        dirs.push(PathBuf::from(d));
    }
    if cfg!(windows) {
        for d in ["C:\\ffmpeg\\bin", "C:\\Program Files\\ffmpeg\\bin"] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

/// A command that never flashes a console window on Windows.
fn quiet_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.stdin(Stdio::null());
    c
}

/// Run a program and collect its output, giving up after `limit`.
fn run(mut cmd: Command, limit: Duration) -> Option<(bool, String)> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + limit;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    Some((ok, reader.join().unwrap_or_default()))
}

/// Blocking the first time (it runs ffmpeg once): never call this on the
/// command thread.
fn tools() -> Option<&'static Tools> {
    TOOLS
        .get_or_init(|| {
            let ffmpeg = find("ffmpeg")?;
            let ffprobe = find("ffprobe")?;
            let mut cmd = quiet_command(&ffmpeg);
            cmd.args(["-hide_banner", "-encoders"]);
            let list = run(cmd, Duration::from_secs(15)).map(|(_, s)| s).unwrap_or_default();
            // Best first. The ones tied to a make of graphics card come
            // last: being in the list doesn't mean the card is in the machine.
            let encoder = [
                "libx264",
                "h264_videotoolbox",
                "h264_mf",
                "libopenh264",
                "h264_qsv",
                "h264_nvenc",
                "h264_amf",
            ]
            .into_iter()
            .find(|e| list.lines().any(|l| l.split_whitespace().nth(1) == Some(*e)));
            crate::log::line(
                "media",
                &format!(
                    "ffmpeg at {}, ffprobe at {}, H.264 encoder: {}",
                    ffmpeg.display(),
                    ffprobe.display(),
                    encoder.unwrap_or("none")
                ),
            );
            Some(Tools { ffmpeg, ffprobe, encoder })
        })
        .as_ref()
}

// ---------------------------------------------------------------------------
// ffprobe
// ---------------------------------------------------------------------------

fn ext_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// (label, capability key) for a container, from ffprobe's format name and
/// the file's extension.
fn container_of(format_name: &str, ext: &str) -> (String, String) {
    let has = |n: &str| format_name.split(',').any(|f| f == n);
    let (label, key) = if has("mp4") || has("mov") {
        match ext {
            "mov" | "qt" => ("QuickTime (.mov)", "mov"),
            "3gp" | "3g2" => ("3GP", "mp4"),
            _ => ("MP4", "mp4"),
        }
    } else if has("matroska") || has("webm") {
        if ext == "webm" { ("WebM", "webm") } else { ("Matroska (.mkv)", "mkv") }
    } else if has("avi") {
        ("AVI", "avi")
    } else if has("asf") {
        ("Windows Media (.wmv)", "wmv")
    } else if has("mpegts") {
        ("MPEG transport stream (.ts)", "ts")
    } else if has("mpeg") {
        ("MPEG program stream (.mpg)", "mpg")
    } else if has("mxf") {
        ("MXF", "mxf")
    } else if has("flv") {
        ("Flash video (.flv)", "flv")
    } else if has("ogg") {
        ("Ogg", "ogv")
    } else {
        return (format!(".{ext}"), ext_key(ext).to_string());
    };
    (label.to_string(), key.to_string())
}

/// Capability key for a container when all there is to go on is the name.
fn ext_key(ext: &str) -> &'static str {
    match ext {
        "mp4" | "m4v" | "3gp" => "mp4",
        "mov" => "mov",
        "webm" => "webm",
        "mkv" => "mkv",
        "avi" => "avi",
        "wmv" => "wmv",
        "ts" | "m2ts" | "mts" => "ts",
        "mpg" | "mpeg" => "mpg",
        "mxf" => "mxf",
        "flv" => "flv",
        "ogv" => "ogv",
        _ => "",
    }
}

fn video_track(s: &Value) -> (Track, bool) {
    let codec = s["codec_name"].as_str().unwrap_or("");
    let profile = s["profile"].as_str().unwrap_or("");
    let pix = s["pix_fmt"].as_str().unwrap_or("");
    let ten_bit = pix.contains("10") || pix.contains("12") || pix.contains("16");
    // 4:2:0 is the only layout hardware players can be counted on for.
    let is_420 = pix.is_empty() || pix.contains("420") || pix == "nv12";
    let mut odd = false;
    let (label, key): (String, &str) = match codec {
        "h264" => {
            odd = ten_bit || !is_420;
            if odd {
                ("H.264 4:2:2 / 10-bit".into(), "h264pro")
            } else {
                ("H.264".into(), "h264")
            }
        }
        "hevc" => {
            odd = !is_420;
            if odd {
                ("HEVC (H.265) 4:2:2".into(), "")
            } else if ten_bit {
                ("HEVC (H.265) 10-bit".into(), "hevc10")
            } else {
                ("HEVC (H.265)".into(), "hevc")
            }
        }
        "prores" => (
            if profile.is_empty() { "ProRes".into() } else { format!("ProRes {profile}") },
            "prores",
        ),
        "av1" => ("AV1".into(), "av1"),
        "vp9" => ("VP9".into(), "vp9"),
        "vp8" => ("VP8".into(), "vp8"),
        "mpeg4" | "msmpeg4v3" | "msmpeg4v2" => ("MPEG-4 (DivX / Xvid)".into(), "mpeg4"),
        "mpeg2video" => ("MPEG-2".into(), "mpeg2"),
        "mpeg1video" => ("MPEG-1".into(), ""),
        "mjpeg" => ("Motion JPEG".into(), "mjpeg"),
        "dnxhd" => ("DNxHD / DNxHR".into(), "dnxhr"),
        "wmv1" | "wmv2" | "wmv3" | "vc1" => ("Windows Media Video".into(), ""),
        "theora" => ("Theora".into(), ""),
        "cfhd" => ("CineForm".into(), ""),
        "hap" => ("HAP".into(), ""),
        "rawvideo" | "v210" | "r10k" => ("Uncompressed video".into(), ""),
        "dvvideo" => ("DV".into(), ""),
        "flv1" | "h263" => ("H.263 / Flash video".into(), ""),
        other => (other.to_ascii_uppercase(), ""),
    };
    let w = s["width"].as_u64().unwrap_or(0);
    let h = s["height"].as_u64().unwrap_or(0);
    let fps = rate(s["avg_frame_rate"].as_str())
        .or_else(|| rate(s["r_frame_rate"].as_str()))
        .unwrap_or(0.0);
    let mut detail = format!("{w}×{h}");
    if fps > 0.0 {
        let shown = if (fps - fps.round()).abs() < 0.005 {
            format!("{}", fps.round() as u32)
        } else {
            format!("{fps:.2}")
        };
        detail.push_str(&format!(" · {shown} fps"));
    }
    (Track { label, key: key.to_string(), detail }, odd)
}

fn audio_track(s: &Value) -> Track {
    let codec = s["codec_name"].as_str().unwrap_or("");
    let (label, key): (String, &str) = match codec {
        "aac" => ("AAC".into(), "aac"),
        "mp3" => ("MP3".into(), "mp3"),
        "ac3" => ("Dolby Digital (AC-3)".into(), "ac3"),
        "eac3" => ("Dolby Digital Plus (E-AC-3)".into(), "eac3"),
        "opus" => ("Opus".into(), "opus"),
        "vorbis" => ("Vorbis".into(), "vorbis"),
        "flac" => ("FLAC".into(), "flac"),
        "alac" => ("Apple Lossless".into(), "alac"),
        "dts" => ("DTS".into(), "dts"),
        "truehd" => ("Dolby TrueHD".into(), ""),
        "wmav1" | "wmav2" | "wmapro" => ("Windows Media Audio".into(), ""),
        "mp2" => ("MPEG audio (MP2)".into(), ""),
        c if c.starts_with("pcm_") => ("PCM (uncompressed)".into(), "pcm"),
        other => (other.to_ascii_uppercase(), ""),
    };
    let ch = s["channels"].as_u64().unwrap_or(0);
    let layout = match ch {
        0 => String::new(),
        1 => "mono".into(),
        2 => "stereo".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} channels"),
    };
    let khz = s["sample_rate"]
        .as_str()
        .and_then(|r| r.parse::<f64>().ok())
        .map(|r| r / 1000.0);
    let mut detail = layout;
    if let Some(k) = khz {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(&format!("{} kHz", if k.fract() == 0.0 { format!("{k:.0}") } else { format!("{k:.1}") }));
    }
    Track { label, key: key.to_string(), detail }
}

/// "60000/1001" → 59.94.
fn rate(s: Option<&str>) -> Option<f64> {
    let s = s?;
    let (a, b) = s.split_once('/')?;
    let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
    (b > 0.0 && a > 0.0).then(|| a / b)
}

fn probe(t: &Tools, path: &str) -> MediaInfo {
    let ext = ext_of(path);
    let mut info = MediaInfo {
        probed: true,
        container: format!(".{ext}"),
        container_key: ext_key(&ext).to_string(),
        ..Default::default()
    };
    let mut cmd = quiet_command(&t.ffprobe);
    cmd.args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"]).arg(path);
    let json: Option<Value> = run(cmd, Duration::from_secs(25))
        .filter(|(ok, _)| *ok)
        .and_then(|(_, s)| serde_json::from_str(&s).ok());
    let Some(json) = json else {
        info.unreadable = true;
        return info;
    };
    let (label, key) = container_of(json["format"]["format_name"].as_str().unwrap_or(""), &ext);
    info.container = label;
    info.container_key = key;
    let empty = Vec::new();
    let streams = json["streams"].as_array().unwrap_or(&empty);
    // Cover art in an audio file is a "video stream" too; it isn't a picture.
    let video = streams.iter().find(|s| {
        s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_u64().unwrap_or(0) == 0
    });
    if let Some(v) = video {
        let (track, odd) = video_track(v);
        info.width = v["width"].as_u64().unwrap_or(0) as u32;
        info.height = v["height"].as_u64().unwrap_or(0) as u32;
        info.fps = rate(v["avg_frame_rate"].as_str())
            .or_else(|| rate(v["r_frame_rate"].as_str()))
            .unwrap_or(0.0);
        info.interlaced = matches!(v["field_order"].as_str(), Some("tt" | "bb" | "tb" | "bt"));
        info.odd_variant = odd;
        info.video = Some(track);
        let duration = json["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
        // Only where the index is exact: a missing tail in an MP4 or MOV is
        // a copy that didn't finish; elsewhere it can be a loose seek.
        let check_tail = matches!(info.container_key.as_str(), "mp4" | "mov");
        let (gop, short) = packet_scan(t, path, duration.filter(|_| check_tail));
        info.gop_s = gop;
        info.cut_short_s = short;
    }
    info.audio = streams.iter().find(|s| s["codec_type"] == "audio").map(audio_track);
    if info.video.is_none() && info.audio.is_none() {
        info.unreadable = true;
    }
    info
}

/// Two facts from the packet headers (nothing is decoded, so this is quick
/// even on large files): seconds between keyframes over the first half
/// minute, and, when `duration` is given, how many seconds short of its
/// promised length the file's picture stops.
fn packet_scan(t: &Tools, path: &str, duration: Option<f64>) -> (Option<f64>, Option<f64>) {
    const HEAD: f64 = 30.0;
    const TAIL: f64 = 4.0;
    // A long file gets two looks: the start, and the last few seconds.
    let tail_from = duration.filter(|d| *d > HEAD + TAIL + 2.0).map(|d| d - TAIL);
    let intervals = match tail_from {
        Some(from) => format!("%+{HEAD},{from:.3}%"),
        None => format!("%+{}", HEAD + TAIL + 2.0),
    };
    let mut cmd = quiet_command(&t.ffprobe);
    cmd.args([
        "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,flags",
        "-of", "csv=p=0", "-read_intervals", &intervals,
    ])
    .arg(path);
    let Some((_, out)) = run(cmd, Duration::from_secs(25)) else { return (None, None) };
    let mut keys: Vec<f64> = Vec::new();
    let mut head_last = 0.0f64;
    let mut last = 0.0f64;
    for line in out.lines() {
        let mut parts = line.split(',');
        let Some(ts) = parts.next().and_then(|p| p.trim().parse::<f64>().ok()) else { continue };
        last = last.max(ts);
        if ts <= HEAD + 0.5 {
            head_last = head_last.max(ts);
            if parts.next().map(|f| f.starts_with('K')).unwrap_or(false) {
                keys.push(ts);
            }
        }
    }
    keys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let gop = match keys.len() {
        0 => None,
        // One keyframe in the whole stretch: at least that far apart.
        1 => (head_last > 2.0).then_some(head_last),
        n => Some((keys[n - 1] - keys[0]) / (n as f64 - 1.0)),
    };
    // More than a second and a half of picture missing at the end.
    let short = duration.map(|d| d - last).filter(|gap| *gap > 1.5);
    (gop, short)
}

// ---------------------------------------------------------------------------
// Verdicts
// ---------------------------------------------------------------------------

/// The media engine, as it reads in the middle of a sentence.
fn machine() -> &'static str {
    if cfg!(target_os = "macos") {
        "this Mac's player"
    } else if cfg!(target_os = "windows") {
        "this PC's player"
    } else {
        "this machine's player"
    }
}

/// The same, to start a sentence with.
fn machine_cap() -> String {
    let m = machine();
    format!("T{}", &m[1..])
}

/// What the engine said it plays, from the control window's live test.
/// None = no answer for that key.
fn can(formats: &Option<Value>, kind: &str, key: &str) -> Option<bool> {
    if key.is_empty() {
        return Some(false);
    }
    formats.as_ref()?.get(kind)?.get(key)?.as_bool()
}

/// Sound that can be carried into an MP4 as it is and still be heard on
/// this machine. Not MP3: it is legal in an MP4, and macOS plays the
/// picture of such a file in silence.
fn keeps_in_mp4(a: &Track, formats: &Option<Value>) -> bool {
    matches!(a.key.as_str(), "aac" | "ac3" | "eac3" | "alac")
        && can(formats, "audio", &a.key).unwrap_or(a.key == "aac")
}

/// Containers every engine this app runs on opens, used when the live test
/// hasn't reported yet.
fn container_default(key: &str) -> bool {
    matches!(key, "mp4" | "mov") || (cfg!(not(target_os = "macos")) && matches!(key, "webm" | "mkv"))
}

/// Work out the verdict for a clip from everything known about it. Cheap;
/// call it whenever one of the inputs changes.
pub fn judge(clip: &mut Clip, formats: &Option<Value>) {
    let ext = ext_of(&clip.path);
    let duration = clip.duration_ms;
    let m = clip.media.get_or_insert_with(|| MediaInfo {
        container: format!(".{ext}"),
        container_key: ext_key(&ext).to_string(),
        ..Default::default()
    });
    m.judged = true;
    m.reasons.clear();
    m.fix = None;
    m.tip = None;
    let who = machine_cap();
    let it = machine();

    // The engine's own answer: did a picture come up?
    let plays = match duration {
        None => {
            m.verdict = "pending".into();
            return;
        }
        Some(d) => d > 0.0,
    };

    if !m.probed {
        // No ffprobe: all there is to say is whether it played.
        if plays {
            m.verdict = "ok".into();
        } else {
            m.verdict = "no".into();
            m.reasons.push(format!(
                "{who} can't play this file{}.",
                if container_default(&m.container_key) { "" } else { " (it doesn't open this kind of file)" }
            ));
            m.reasons.push(
                "To say exactly why, and to convert it here, AVPlayback needs ffmpeg, which wasn't found on this machine."
                    .into(),
            );
        }
        return;
    }

    if m.unreadable {
        m.verdict = if plays { "ok".into() } else { "no".into() };
        if !plays {
            m.reasons.push(
                "This file can't be read as video. It may be damaged or incomplete (a copy that didn't finish?)."
                    .into(),
            );
        }
        return;
    }

    let Some(video) = m.video.clone() else {
        m.verdict = "no".into();
        m.reasons.push("This file has sound but no picture. AVPlayback plays video files.".into());
        return;
    };
    let audio = m.audio.clone();
    let container_ok = can(formats, "containers", &m.container_key)
        .unwrap_or_else(|| container_default(&m.container_key));
    let video_ok = can(formats, "video", &video.key).unwrap_or(matches!(video.key.as_str(), "h264"));
    // What the player made of this file's sound: its own report where it
    // gives one, otherwise what happened when it was handed a sample of
    // the same kind.
    let silent = match (&audio, m.sound) {
        (None, _) => false,
        (Some(_), Some(heard)) => !heard,
        (Some(a), None) => can(formats, "audio", &a.key) == Some(false),
    };
    let audio_keeps = audio.as_ref().map(|a| keeps_in_mp4(a, formats)).unwrap_or(true);

    if plays {
        m.verdict = "ok".into();
        // Plays, but silently?
        if let (Some(a), true) = (&audio, silent) {
            m.verdict = "note".into();
            m.reasons.push(format!(
                "The picture plays, but the sound is {}, which {it} doesn't play: this clip is silent here.",
                a.label
            ));
            m.reasons
                .push("The fix keeps the picture exactly as it is and re-encodes only the sound.".into());
            m.fix = Some("remux".into());
        }
        if let Some(gap) = m.cut_short_s {
            m.verdict = "note".into();
            m.reasons.insert(
                0,
                format!(
                    "This file is cut short: the last {} of picture {} missing. The copy probably didn't finish. It plays up to that point and then stops. Copy the file again.",
                    if gap >= 120.0 { format!("{:.0} minutes", gap / 60.0) } else { format!("{gap:.0} seconds") },
                    "are"
                ),
            );
        }
        if let Some(g) = m.gop_s {
            if g >= 3.0 {
                m.tip = Some(format!(
                    "Keyframes in this file are about {} apart. That's fine for playing it start to finish. Jumping around in it (rehearsal jumps, a backup deck catching up) is slower than with a keyframe every second or two.",
                    if g >= 25.0 { "30 seconds or more".to_string() } else { format!("{g:.0} seconds") }
                ));
            }
        }
        return;
    }

    // It won't play: say why and pick the cheapest fix.
    m.verdict = "no".into();
    if !container_ok {
        if video_ok {
            m.reasons.push(format!(
                "{who} doesn't open {} files. The picture inside is {}, which it does play, so the fix is a rewrap into an MP4: fast, and the picture isn't touched.",
                m.container, video.label
            ));
            if let (Some(a), false) = (&audio, audio_keeps) {
                m.reasons.push(format!("The sound ({}) is re-encoded to AAC.", a.label));
            }
            m.fix = Some("remux".into());
        } else {
            m.reasons.push(format!(
                "{who} doesn't open {} files, and the picture inside ({}) isn't a kind it plays either.",
                m.container, video.label
            ));
            m.reasons.push("Converting re-encodes it to H.264 in an MP4, which every machine plays.".into());
            m.fix = Some("transcode".into());
        }
    } else if !video_ok {
        m.reasons.push(if m.odd_variant {
            format!(
                "The picture is {}: a professional variant that cameras and edit systems write and that {it} doesn't play.",
                video.label
            )
        } else {
            format!("The picture in this file is {}, which {it} doesn't play.", video.label)
        });
        m.reasons.push("Converting re-encodes it to H.264 in an MP4, which every machine plays.".into());
        m.fix = Some("transcode".into());
    } else {
        m.reasons.push(format!(
            "{who} couldn't open this file, though what's inside ({} in {}) is a kind it normally plays. The file may be damaged, or written in a way the player doesn't accept.",
            video.label, m.container
        ));
        m.reasons.push("Converting writes a clean H.264 MP4 from it.".into());
        m.fix = Some("transcode".into());
    }
}

/// The control window's test of one file: picture size and, where the
/// engine can tell, whether it has sound it will play.
pub fn apply_decode(clip: &mut Clip, formats: &Option<Value>, _w: u32, _h: u32, has_audio: Option<bool>) {
    let ext = ext_of(&clip.path);
    let m = clip.media.get_or_insert_with(|| MediaInfo {
        container: format!(".{ext}"),
        container_key: ext_key(&ext).to_string(),
        ..Default::default()
    });
    m.sound = has_audio;
    judge(clip, formats);
}

// ---------------------------------------------------------------------------
// The probe worker
// ---------------------------------------------------------------------------

static PROBING: AtomicBool = AtomicBool::new(false);
static PROBE_AGAIN: AtomicBool = AtomicBool::new(false);

/// Examine every clip that hasn't been examined, and judge every clip whose
/// verdict is out of date. Returns at once; the work happens on its own
/// thread, one file at a time.
pub fn probe_pending(app: AppHandle) {
    PROBE_AGAIN.store(true, Ordering::SeqCst);
    if PROBING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        while PROBE_AGAIN.swap(false, Ordering::SeqCst) {
            let t = tools();
            let shared = app.state::<Shared>();
            {
                let mut st = shared.st();
                if st.ffmpeg != t.is_some() {
                    st.ffmpeg = t.is_some();
                }
            }
            loop {
                // Next clip ffprobe hasn't seen.
                let next = {
                    let st = shared.st();
                    st.clips
                        .iter()
                        .find(|c| !c.missing && !c.media.as_ref().map(|m| m.probed).unwrap_or(false))
                        .map(|c| (c.id.clone(), c.path.clone()))
                };
                let (Some(t), Some((id, path))) = (t, next) else { break };
                let found = probe(t, &path);
                let mut st = shared.st();
                let formats = st.formats.clone();
                if let Some(c) = st.clips.iter_mut().find(|c| c.id == id && c.path == path) {
                    let sound = c.media.as_ref().and_then(|m| m.sound);
                    c.media = Some(MediaInfo { sound, ..found });
                    judge(c, &formats);
                }
                drop(st);
                state::broadcast(&app);
            }
            // Verdicts that an input changed under (the engine's test
            // arrived, the capability list arrived).
            {
                let mut st = shared.st();
                let formats = st.formats.clone();
                for c in st.clips.iter_mut() {
                    if !c.media.as_ref().map(|m| m.judged).unwrap_or(false) {
                        judge(c, &formats);
                    }
                }
            }
            state::save(&app);
            state::broadcast(&app);
        }
        PROBING.store(false, Ordering::SeqCst);
        // A request that arrived as the loop was ending.
        if PROBE_AGAIN.load(Ordering::SeqCst) {
            probe_pending(app);
        }
    });
}

// ---------------------------------------------------------------------------
// Converting
// ---------------------------------------------------------------------------

/// Where the converted copy goes: beside the original when that folder can
/// be written to, otherwise beside the app's own files.
fn output_paths(app: &AppHandle, src: &Path, tag: &str) -> Option<(PathBuf, PathBuf)> {
    let stem = src.file_stem()?.to_string_lossy().into_owned();
    let stem = stem.strip_suffix(".avplayback").unwrap_or(&stem).to_string();
    let make = |dir: &Path| {
        // Never over the file being read, never over an earlier copy.
        let mut out = dir.join(format!("{stem}.{tag}.mp4"));
        let mut n = 2;
        while out == src || out.exists() {
            out = dir.join(format!("{stem}.{tag}{n}.mp4"));
            n += 1;
        }
        let tmp = dir.join(format!("{stem}.{tag}-partial.mp4"));
        (out, tmp)
    };
    let writable = |dir: &Path| {
        let probe = dir.join(".avplayback-write-test");
        let ok = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    };
    if let Some(dir) = src.parent().filter(|d| writable(d)) {
        return Some(make(dir));
    }
    let dir = state::data_dir(app)?.join("converted");
    std::fs::create_dir_all(&dir).ok()?;
    Some(make(&dir))
}

fn set_job(app: &AppHandle, f: impl FnOnce(&mut ConvertJob)) {
    let shared = app.state::<Shared>();
    {
        let mut st = shared.st();
        if let Some(job) = st.convert.as_mut() {
            f(job);
        }
    }
    state::broadcast(app);
}

/// Start converting a clip. One conversion at a time.
pub fn convert(app: AppHandle, id: String, mode: String) {
    let shared = app.state::<Shared>();
    let cancel = Arc::new(AtomicBool::new(false));
    let (path, info, duration_ms, trim) = {
        let mut st = shared.st();
        if st.convert.as_ref().map(|j| j.status == "running").unwrap_or(false) {
            return;
        }
        let Some(c) = st.clips.iter().find(|c| c.id == id) else { return };
        let found = (
            c.path.clone(),
            c.media.clone().unwrap_or_default(),
            c.duration_ms.unwrap_or(0.0),
            (mode == "trim").then_some((c.in_ms, c.out_ms)),
        );
        st.convert = Some(ConvertJob {
            clip: id.clone(),
            name: c.name.clone(),
            mode: mode.clone(),
            percent: 0.0,
            status: "running".into(),
            message: None,
        });
        found
    };
    *shared.convert_kill.lock().unwrap() = Some(cancel.clone());
    state::broadcast(&app);

    std::thread::spawn(move || {
        let result = run_convert(&app, &path, &info, &mode, duration_ms, trim, &cancel);
        let shared = app.state::<Shared>();
        *shared.convert_kill.lock().unwrap() = None;
        match result {
            Ok(out) => {
                let out_s = out.to_string_lossy().into_owned();
                crate::log::line("media", &format!("converted {path} -> {out_s} ({mode})"));
                {
                    let mut st = shared.st();
                    if let Some(c) = st.clips.iter_mut().find(|c| c.id == id && c.path == path) {
                        // Same clip, new file: trims, loop and level stay.
                        c.path = out_s.clone();
                        c.duration_ms = None;
                        c.missing = false;
                        c.fp = None;
                        c.media = None;
                        if trim.is_some() {
                            // The new file is the trimmed range, whole.
                            c.in_ms = 0.0;
                            c.out_ms = None;
                        }
                    }
                    if let Some(job) = st.convert.as_mut() {
                        job.percent = 100.0;
                        job.status = "done".into();
                        job.message = Some(format!(
                            "Done. The playlist now uses {}. The original file is untouched.",
                            out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(out_s)
                        ));
                    }
                }
                state::save(&app);
                state::playlist_changed(&app);
                state::broadcast(&app);
                probe_pending(app.clone());
            }
            Err(e) => {
                let cancelled = cancel.load(Ordering::SeqCst);
                if !cancelled {
                    crate::log::line("media", &format!("convert failed for {path}: {e}"));
                }
                set_job(&app, |job| {
                    job.status = if cancelled { "cancelled".into() } else { "failed".into() };
                    job.message = Some(if cancelled { "Cancelled. Nothing was changed.".into() } else { e });
                });
            }
        }
    });
}

fn run_convert(
    app: &AppHandle,
    path: &str,
    info: &MediaInfo,
    mode: &str,
    duration_ms: f64,
    trim: Option<(f64, Option<f64>)>,
    cancel: &Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    let t = tools().ok_or("ffmpeg wasn't found on this machine, so there is nothing to convert with.")?;
    let src = Path::new(path);
    if !src.is_file() {
        return Err("The file isn't where the playlist says it is.".into());
    }
    let tag = if trim.is_some() { "trimmed" } else { "avplayback" };
    let (out, tmp) = output_paths(app, src, tag).ok_or("No folder to write the converted file to.")?;
    let formats = app.state::<Shared>().st().formats.clone();

    let mut cmd = quiet_command(&t.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-y"]);
    // How much picture the progress bar is counting toward.
    let mut total_ms = duration_ms;
    if let Some((in_ms, out_ms)) = trim {
        // Before the input: a fast jump that is still frame-accurate,
        // because the picture is re-encoded from there.
        cmd.args(["-ss", &format!("{:.3}", in_ms.max(0.0) / 1000.0)]);
        let end = out_ms.unwrap_or(duration_ms);
        if end > in_ms {
            cmd.args(["-t", &format!("{:.3}", (end - in_ms) / 1000.0)]);
            total_ms = end - in_ms;
        }
    } else if mode == "remux" {
        // Files from old cameras and capture cards often lack timestamps.
        cmd.args(["-fflags", "+genpts"]);
    }
    cmd.arg("-i").arg(src);
    cmd.args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn"]);
    let duration_ms = total_ms;

    let fps = if info.fps > 0.0 { info.fps } else { 30.0 };
    let has_audio = info.audio.is_some() || !info.probed;
    let audio_keeps = info
        .audio
        .as_ref()
        .map(|a| keeps_in_mp4(a, &formats))
        .unwrap_or(false)
        // The player already showed it can't make sound from this track.
        && info.sound != Some(false);

    if mode == "remux" {
        cmd.args(["-c:v", "copy"]);
        // Apple's players only accept HEVC in an MP4 under this tag.
        if info.video.as_ref().map(|v| v.key.starts_with("hevc")).unwrap_or(false) {
            cmd.args(["-tag:v", "hvc1"]);
        }
        if has_audio {
            if audio_keeps {
                cmd.args(["-c:a", "copy"]);
            } else {
                cmd.args(["-c:a", "aac", "-b:a", "320k", "-ar", "48000"]);
            }
        }
    } else {
        let enc = t
            .encoder
            .ok_or("This copy of ffmpeg has no H.264 encoder, so it can rewrap files but not re-encode them.")?;
        // A keyframe every second: fast jumps, quick catch-up on a backup.
        let gop = fps.round().max(1.0) as u32;
        let mut filters: Vec<&str> = Vec::new();
        if info.interlaced {
            filters.push("yadif");
        }
        // H.264 4:2:0 needs even dimensions.
        if info.width % 2 == 1 || info.height % 2 == 1 {
            filters.push("scale=trunc(iw/2)*2:trunc(ih/2)*2");
        }
        if !filters.is_empty() {
            cmd.args(["-vf", &filters.join(",")]);
        }
        cmd.args(["-c:v", enc, "-pix_fmt", "yuv420p", "-g", &gop.to_string()]);
        if enc == "libx264" {
            // Leave half the machine for whatever is on program.
            let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2;
            cmd.args(["-preset", "fast", "-crf", "17", "-threads", &threads.max(1).to_string()]);
        } else {
            // About 20 Mb/s at 1080p, scaled by picture size and frame rate.
            let px = (info.width.max(640) as f64) * (info.height.max(360) as f64);
            let mbps = (px / 1.0e6 * 10.0 * (fps / 30.0).max(1.0).sqrt()).clamp(6.0, 120.0);
            cmd.args(["-b:v", &format!("{mbps:.0}M")]);
            if enc == "h264_videotoolbox" {
                cmd.args(["-allow_sw", "1"]);
            }
        }
        if has_audio {
            cmd.args(["-c:a", "aac", "-b:a", "320k", "-ar", "48000"]);
        }
    }
    cmd.args(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"]).arg(&tmp);

    let mut child: Child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg didn't start: {e}"))?;
    let stdout = child.stdout.take().ok_or("ffmpeg gave no progress output.")?;
    let mut stderr = child.stderr.take().ok_or("ffmpeg gave no error output.")?;
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    // A watcher that can stop ffmpeg even when it has gone quiet.
    let child = Arc::new(Mutex::new(child));
    let finished = Arc::new(AtomicBool::new(false));
    {
        let (child, cancel, finished) = (child.clone(), cancel.clone(), finished.clone());
        std::thread::spawn(move || {
            while !finished.load(Ordering::SeqCst) {
                if cancel.load(Ordering::SeqCst) {
                    let _ = child.lock().unwrap().kill();
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }

    let mut last_sent = Instant::now() - Duration::from_secs(1);
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        // "out_time_ms" is in microseconds, whatever its name says.
        let us = line
            .strip_prefix("out_time_us=")
            .or_else(|| line.strip_prefix("out_time_ms="))
            .and_then(|v| v.trim().parse::<f64>().ok());
        if let (Some(us), true) = (us, duration_ms > 0.0) {
            if last_sent.elapsed() >= Duration::from_millis(300) {
                last_sent = Instant::now();
                let pct = (us / 1000.0 / duration_ms * 100.0).clamp(0.0, 99.0);
                set_job(app, |job| job.percent = pct);
            }
        }
    }
    let status = child.lock().unwrap().wait();
    finished.store(true, Ordering::SeqCst);
    let errors = errors.join().unwrap_or_default();

    if cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&tmp);
        return Err("cancelled".into());
    }
    let ok = status.map(|s| s.success()).unwrap_or(false)
        && std::fs::metadata(&tmp).map(|m| m.len() > 1024).unwrap_or(false);
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        // ffmpeg's last line is the one that says what went wrong.
        let why = errors
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("ffmpeg stopped without saying why")
            .chars()
            .take(240)
            .collect::<String>();
        return Err(format!("The conversion failed: {why}"));
    }
    let _ = std::fs::remove_file(&out);
    std::fs::rename(&tmp, &out).map_err(|e| format!("The converted file couldn't be put in place: {e}"))?;
    Ok(out)
}

/// Stop a running conversion, or dismiss the result of a finished one.
pub fn cancel_convert(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let running = shared.convert_kill.lock().unwrap().clone();
    match running {
        Some(flag) => flag.store(true, Ordering::SeqCst),
        None => {
            shared.st().convert = None;
            state::broadcast(app);
        }
    }
}
