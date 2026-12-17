# AVPlayback

Playlist video playback for live events — a PlaybackPro-style clip player
built with Tauri + React, sharing RunTime's architecture and UI language.
An operator cues clips on the **control window** and punches **TAKE**; the
**output window** plays them full screen on a second display. A built-in web
server makes both views available to any browser on the network.

## Architecture

```
┌────────────────────────  Rust (src-tauri)  ───────────────────────┐
│  state.rs    single source of truth: playlist, transport intent,   │
│              end-of-clip behavior, settings. One ordered command   │
│              dispatcher: every source (window, hotkey, web, sync,  │
│              PlaybackPro port) goes through it, and Show Lock is   │
│              enforced there                                        │
│  server.rs   axum web server: the built UI at /control and         │
│              /output, state over /ws, playlist media at /media/:id │
│              (range requests), the guide at /help                  │
│  display.rs  output window: displays remembered by identity,       │
│              hot-plug, Identify, span across several displays      │
│  media.rs    ffprobe verdicts ("why won't this play") and Convert  │
│  sync.rs     backup decks: discovery, consent, media mirror,       │
│              sync roll (the backup chases the main's clock)        │
│  control.rs  PlaybackPro-compatible TCP 4647 / UDP 7000            │
│  log.rs      dated log of every command and its source             │
│  power.rs    keeps the machine awake while the app runs            │
└────────────────────────────────────────────────────────────────────┘
          ▲ Tauri IPC + events                ▲ WebSocket
┌─────────┴──────────────┐        ┌───────────┴───────────────┐
│  native windows        │        │  web remote, Stream Deck  │
│  control / output      │        │  http://<ip>:3100/control │
└────────────────────────┘        │  http://<ip>:3100/output  │
                                  └───────────────────────────┘
```

- **All state lives in Rust**, but the *media clock* lives in the output
  window's `<video>` element: it obeys transport intent (load / seek /
  play / pause, versioned with `loadSeq`/`seekSeq` so echoes can't replay
  stale commands) and reports real position/duration back twice a second
  via `mediaStatus`. Between reports the Rust side extrapolates
  (`TransportState::rebase`), so every snapshot is current and every
  client renders smooth timecodes from local `requestAnimationFrame`
  extrapolation — no tick traffic.
- **Media over HTTP.** Clips are streamed from the built-in server by
  playlist id. That gives native and web outputs the same path, seeking via
  range requests, and means only playlisted files are ever reachable.
- **The output shows picture and nothing else.** Errors, warnings and
  prompts go to an alerts strip on the control window. The output holds two
  `<video>` elements and swaps them, so the next clip is decoded before the
  cut (takes start in roughly 70–150 ms).
- **Durations and playability** are confirmed by the native control window,
  which really decodes each clip once (`loadeddata`), alongside ffprobe.
- **Persistence.** Playlist (paths, names, durations), end mode, hotkeys,
  volume, display and network settings are saved to the app config dir
  (`~/Library/Application Support/com.avplayback.app/state.json`),
  written atomically and debounced, and restored on launch. Files that
  vanished show as *missing*.

## Formats

Playback uses the OS media engine (WKWebView/AVFoundation on macOS,
WebView2 on Windows, WebKitGTK on Linux), so what plays depends on the
machine. **H.264 + AAC in `.mp4`/`.mov` plays everywhere.**

- **The Formats panel is measured, not assumed.** `canPlayType` is wrong in
  both directions, so at startup the app plays 32 tiny built-in samples
  (`src-tauri/format-samples/`, made by `tools/make-format-samples.sh`) and
  lists what decoded. On macOS that includes ProRes, HEVC, AV1, VP9 and
  `.ts`; not `.mkv`, `.avi`, `.wmv`, `.mxf`, DNxHR or DTS sound.
- **Every clip gets a verdict** (`media.rs`): ffprobe reads the container,
  tracks, keyframe spacing and whether the file is cut short; the control
  window confirms by decoding. The result is plain words under the
  playlist: plays here / no sound here / file is cut short / won't play
  here, and why.
- **Convert** fixes it in place: *rewrap* (same picture into `.mp4`,
  seconds), *transcode* (H.264, a keyframe every second), or a *trimmed
  copy* of a looping clip. Output is `<name>.avplayback.mp4` beside the
  original; the original is never touched.
- Convert and the detailed verdicts need **ffmpeg + ffprobe**. The app looks
  beside its own executable, then on `PATH`, Homebrew's folders and
  `C:\ffmpeg\bin`. Release builds don't bundle it yet.

## External control

AVPlayback answers DT Videolabs PlaybackPro Plus's published network
protocol on **TCP 4647** and **UDP 7000** (raw ASCII commands, no
terminators): `TA` `KL` `OP` `PA` `PL` `PR` `NX` `CL` `GO<n>` `GT<n>`
`10/20/30` `OI` `OO` `O-` `O+` `OR` `OF` `ES` `EE` `LT` `SL` `EL`.
Bitfocus Companion's stock *"DT Videolabs PlaybackPro Plus"* module
drives it unmodified — add the connection, enter the deck's IP, choose
TCP or UDP. Unsupported PlaybackPro commands are accepted and ignored.
The full JSON command set is also scriptable over `/ws` (see
`desktop-ui/src/types.ts` for the schema).

## Backup sync (media mirror + sync roll)

Decks discover each other via UDP beacons (port 3101). The main deck's
**Backup Sync** dropdown picks a follower; **the backup's operator has to
accept**. From then on the backup is maintained from the main deck:

- **Media**: clips are fingerprinted (sha256 over size + first/last
  64 KiB) and any content the backup lacks is pushed to it over HTTP
  into a managed cache (`sync-media/`), with progress in the sync row.
  Unreferenced cache files are pruned automatically.
- **Layout**: playlist order, names, trims, loops, per-clip levels and
  durations are re-sent (debounced) after every change.
- **Transport**: take/kill/pause/seeks/cueing/end-mode mirror live,
  addressed by content fingerprint.
- **Sync roll**: the main sends its playhead five times a second. The
  backup chases it by nudging its own playback rate (never the main's)
  and settles within a frame; both decks show the offset in ms.

Followers never re-forward, so decks can't loop. The backup keeps the
playlist it had before and can restore it. Geometry, master volume and
output-display selection stay per-deck.

## Show safety

- **Show Lock** blocks everything that could change the picture by
  accident (restart, jumps, trims, removing clips, display/network
  settings, convert, update) from every source; TAKE, Pause, KILL,
  cueing and audio keep working.
- TAKE with nothing cued does nothing; two takes within 350 ms are one.
- Quitting with a clip on the output asks first.
- The machine is kept awake; updates are only announced, never installed
  unasked.
- A dated log (`~/Library/Logs/com.avplayback.app/` on macOS) records
  every command with its source.

## Displays and spanning

The output display is remembered by identity, survives re-plugging, and
moves rather than vanishes when a display is pulled. **Span Displays as
One Canvas** stretches the output over two or more displays (any outputs
the OS sees as separate displays). On macOS a window can only cross
displays when *Displays have separate Spaces* is off; the app warns.

## Stream Deck

`streamdeck/` holds a dependency-free plugin (ten keys, drawn from live
state). It isn't on Elgato's Marketplace: the app serves the packaged
file at `/streamdeck-plugin`, linked from the guide. `streamdeck/build.sh`
repacks it; run it before building the app when the plugin changes,
because the app embeds the package.

## Show features

- **Hints** (pop-up explanations on every control) can be switched off;
  **Quick Start** is a one-minute tour on the real controls.
- Per-clip **⟳ LOOP** toggle in the playlist (overrides the end mode).
  Now Playing shows a LOOP chip while a looping clip plays.
- Per-clip **in/out trim**: play or scrub to the spot, Mark In (I) /
  Mark Out (O). Timecodes, totals and end-of-clip behavior follow the
  trim; markers show on the progress bar.
- **Rehearsal jumps**: Last 30 / Last 20 / Last 10 seconds of the clip.
- Per-clip **audio level** × master volume.
- **Output geometry**: Fit / Fill / Stretch / forced 16:9 / forced 4:3,
  plus 25–200% scale — applied to the output and the control preview.

## Development

```sh
pnpm install                      # once, in / and in desktop-ui/
pnpm dev                          # = tauri dev (control window + vite HMR)
pnpm build                        # = tauri build (bundled .app)
```

Two decks on one machine for testing: `PLAYBACK_PORT`, `PLAYBACK_STATE`
(the media cache follows it), `PLAYBACK_NAME`, and
`PLAYBACK_OUTPUT_RECT="x,y,w,h"` to keep the output in a small window.
`PLAYBACK_FFMPEG_DIR` points at a specific ffmpeg.

Notes:

- The web server serves `desktop-ui/dist`, so run
  `pnpm --dir desktop-ui build` once before testing the web remote against a
  dev build (debug builds read the folder from disk; release builds embed it).
- The vite dev server (port 5174) proxies `/ws` and `/media` to
  `localhost:3100`, so `http://localhost:5174/control` works in a plain
  browser during development.
- Default server port is 3100 so AVPlayback and RunTime can share a machine.
