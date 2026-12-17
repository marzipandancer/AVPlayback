# AVPlayback hand-off

Newest block first. Status lives here; durable facts live in README.md and
the cheat sheet (`AVPlayback_CheatSheet.html`).

## 2026-12-17 — 0.2.0 (built, not released): the show-readiness rebuild

A full review was asked for because the app is going to be used as a real
playback source. The review is `REVIEW_2026-12-17.md`. The build that followed
it is what this block describes.

### State, checked at hand-off

- **Where the work is:** worktree `~/.jensticle-worktrees/avplayback-ui-fixes`,
  branch **`show-ready`**, cut from `109f2b1` (v0.1.6). Tree clean after the
  docs commit. Pushed to GitHub 2026-12-17. **No tag, no release.**
- **`~/AVPlayback`** is on local branch `timeline-wip` (`8357e7d`): the Aug 4
  timeline work, committed there so a checkout can't lose it. Not part of
  0.2.0. `master` and the GitHub branches are untouched.
- **Version:** 0.2.0 in `src-tauri/tauri.conf.json` and `Cargo.toml`.
- **The installed app** on the build Mac is still **0.1.6**.
  A 0.2.0 bundle built from this branch is at
  `src-tauri/target/release/bundle/macos/AVPlayback.app` in the worktree
  (app only: no installer, not signed for the updater). It shares the real
  `state.json` with the installed app. Reading the code, 0.1.6 can still load
  what 0.2.0 saves (every field 0.1.6 reads is still written, new ones are
  ignored); that was read, not run. A copy of the real playlist as it was is
  beside it: `state.json.bak-20261217`.
- **Tests:** the repo has no automated test suite. What was run is the
  scripted checks below, by hand, on this Mac, against test copies with their
  own state (`tools/test-deck.sh`). The last code change was `abeaa7b`; the
  commit after it is docs, tools and a CI file only.
- **The scratch folder is gone after a reboot.** The tools worth keeping were
  moved into the repo (`tools/`, `streamdeck/test/`). The awkward-format test
  files were not kept; `tools/make-format-samples.sh` shows how they were made.

### What was built (commits on `show-ready`)

| Commit | What |
|---|---|
| `195f831` | The review; stray `.orig` files removed |
| `41a434a` | Show safety: one ordered command dispatcher, picture-only output, two-player output (takes start in about 70–150 ms), alerts strip, Show Lock, take guard, quit prompt, keep-awake, dated log, displays remembered by identity, hot-plug, Identify, announced-only updates |
| `43d1749` | Sync roll: backup consent, fingerprint addressing, 5 Hz clock, the backup chases by nudging its own rate |
| `4d3b8d0` | Formats: ffprobe + decode verdicts, Convert (rewrap / H.264 / trimmed copy), the measured Formats panel, `.ts` served with the right type |
| `bf377de` | Span: native full-canvas window on macOS, two early warnings, Esc ends it |
| `8cac820` | Hints on/off, Quick Start tour |
| `69357a1` | Stream Deck plugin (ten keys, live tally), sideloaded |
| `abeaa7b` | In-app guide rewritten; the app serves the plugin at `/streamdeck-plugin` |
| docs commit | README, cheat sheet, this file, test tools, `test-build.yml` |

### What was asked for, and where each one landed

The owner's own words and approvals are in `HANDOFF.private.md`, beside this
file on the build Mac (not in the repo). In short: building the review's list
was approved through item 6 of its build order; local commits and pushing this
branch were approved; **tagging or releasing 0.2.0 is not**, nor is bundling
ffmpeg binaries until their source is chosen.

- **Sync roll that started "off by quite a bit".** It wasn't UDP vs TCP
  (commands already went over one ordered connection). The backup started
  late by its own load time and the old chase corrected with visible seeks
  once a second. Now `sync.rs` `clock_sender` (line 69) sends the main's
  playhead five times a second; the backup's output (`OutputView.tsx`, the
  chase block from line 334) eases its playback rate until level and only
  hard-jumps on a big error. Ruling: if a deck has to move, it is the backup.
  **Checked:** two copies on one Mac, `tools/synctest.mjs`: settles within
  2 ms, stays inside a frame. **Not checked:** two separate machines, a PC as
  the backup, a real show file over a real network.
- **Say why a file won't play; convert it; publish what plays.** (1) Every
  clip gets a verdict in plain words (`media.rs` `judge`, line 560; shown by
  `ClipFileStrip`, `ControlView.tsx` line 873). (2) Convert in the app
  (`media.rs` `convert`, line 835): rewrap for `.mkv`/`.avi`, H.264 for the
  rest, original never touched. (3) A **Formats** button above the playlist
  (`FormatsModal`, line 1015) whose list is measured on the machine at startup
  (`formats.ts` `testFormats`), because what the browser engine claims is
  wrong in both directions. Downloading a codec isn't possible: the app plays
  through the system's own engine, which takes no add-on codecs. **Checked on
  a Mac:** 15 awkward files got the right verdict; mkv, avi and DTS rewraps
  played with sound afterwards; WMV, DNxHR and MPG re-encodes played; cancel
  left nothing behind. **Not checked:** anything on Windows; very large files;
  a conversion on a drive that fills up.
- **One canvas across several outputs** (a dock, USB-C adapters, graphics-card
  ports: nothing brand-specific). ⚙ → Output Display → Span Displays as One
  Canvas (`display.rs` `place`, `cover_span` line 236, `span_checks` line
  317). **Checked:** on a Mac the output window reaches the full canvas size
  above everything, both warnings appear, and it returns to normal when the
  span is cleared. **Not checked:** a span actually holding across two
  displays. macOS pulls a window back onto one display while "Displays have
  separate Spaces" is on (confirmed with a bare test window, so it's the
  system, not the app). Windows span: written, never run. Esc-ends-span:
  written, never pressed.
- **Tooltips on/off and a tour.** **Hints: On/Off** and **Quick Start** at the
  bottom of the window (`hints.tsx`). **Checked** in a browser against a test
  copy. **Not checked:** in the native window on a first launch.
- **A Stream Deck plugin without the Elgato store.** `streamdeck/` is a
  sideloaded plugin; the app hands the file out from its guide. **Checked:**
  against a stand-in for the Stream Deck app (`streamdeck/test/fakedeck.js`)
  on both socket paths, and Elgato's own validator and packer pass it. **Not
  checked: a real Stream Deck.**
- **Cross-platform.** The Windows-only code paths were written but never run:
  keep-awake (`power.rs`), hidden ffmpeg console windows, span placement, the
  `h264_mf` encoder choice, the WebView2 browser arguments in
  `tauri.conf.json`. See the PC checklist.
- **What wasn't asked for** (review section 1, show safety): all of 1.1–1.13
  is in `41a434a`. The output shows picture only; messages go to `AlertsStrip`
  (`ControlView.tsx` line 360) via `state.rs` `set_alert` (line 1363).

### Not verified by any test or person

- Anything at all on **Windows** or Linux.
- Two **separate machines** in a sync roll.
- A span **holding across two real outputs**, on either system.
- The plugin on a **real Stream Deck**.
- The **quit prompt** and **Esc-ends-span** from the native windows (the
  commands behind them were exercised; the key presses and the window's close
  button were not).
- **Display hot-plug** and **Identify** with a display actually pulled or
  looked at.
- A **release build** beyond a smoke test: the checks ran on debug builds
  with the UI embedded. The 0.2.0 `.app` was started once on its own port and
  state: pages served, a take rolled 189 ms after the command, pause and kill
  worked, ffmpeg was found. Nothing more.
- **The Windows installer itself.** `test-build.yml` ran on 2026-12-17 (tag
  `test-0.2.0-1`) and the Windows build compiled with no warnings, which is
  the first time the Windows-only code has been through a compiler. Nobody
  has installed or opened the `.msi`.
- A long show: hours of play, hundreds of takes.

### Limits and decisions the owner can overrule

- **Trimmed loops still hitch slightly at the wrap** unless the clip gets
  "Make a trimmed copy". Long form: the guide's Troubleshooting table.
- **MP3 sound is always re-encoded to AAC on a rewrap**, because MP3 inside an
  MP4 plays silent on macOS.
- **Convert writes beside the original** (`name.avplayback.mp4`); a read-only
  folder falls back to the app's own `converted/` folder.
- **Show Lock blocks Restart and jumps** as well as edits. If rehearsal jumps
  should stay live under the lock, it's one line in `locked_in_show`
  (`state.rs` line 1463).
- **A backup must be accepted by its operator.** A main it has accepted
  before is remembered (`trusted_mains`, `state.rs` line 2019).
- **The Stream Deck plugin's identifier is `com.avplayback.streamdeck`** and
  its author reads "AVPlayback". Changing either later means re-adding keys.
- **A mutual link (A backs up B while B backs up A) isn't refused yet.**
- No code signing: macOS "damaged" and Windows SmartScreen warnings remain.

### Open decisions

1. **ffmpeg in the installers: where do the binaries come from?** ffmpeg.org
   doesn't publish builds; it links to third parties (evermeet.cx for Mac,
   with no Apple Silicon build stated; gyan.dev and BtbN for Windows). Until
   that's decided the app uses an ffmpeg installed on the machine
   (`brew install ffmpeg`, `winget install ffmpeg`).
2. **A real span test on a Mac** needs "Displays have separate Spaces" off,
   then a log out and in.
3. **The PC pass** (checklist below), then two real machines for the sync roll
   and a real Stream Deck.
4. **When to tag 0.2.0.**

### PC checklist (for the session on the PC)

Get the build first. A Windows installer of this branch is already built:
`AVPlayback_0.2.0_x64_en-US.msi`, inside the artifact
`AVPlayback-windows-test` on
https://github.com/marzipandancer/AVPlayback/actions/runs/50163681866
(download needs a GitHub sign-in; kept until 2027-03-17). It is commit
`0be0b98`. For a newer one, push another tag named `test-…` (for example
`git tag test-0.2.0-2 && git push origin test-0.2.0-2`): `test-build.yml`
builds a `.msi` and attaches it to that run, with no release and no update
notice. Or clone the branch on the PC and build
(`pnpm install` in the root and in `desktop-ui`, then
`pnpm tauri build --bundles msi`). Then `winget install ffmpeg`.

1. First run: does Windows ask about the firewall, and are 3100, 3101, 4647
   and 7000 reachable from another machine afterwards.
2. **Formats** panel: what does this PC's list say? Write the table into the
   cheat sheet. Add `.mov` H.264, `.mov` with PCM sound, HEVC, `.mkv`, ProRes
   and check each verdict against what really happens on the output.
3. Sound-only verdicts: WebView2 may not report sound tracks the way WKWebView
   does (`audioTracks`). Does a DTS or silent file still say NO SOUND HERE,
   and does a normal file never say it?
4. Convert: rewrap an `.mkv`, re-encode a WMV. No console window should flash.
   Which encoder did the log pick (`h264_mf` is expected with winget's build:
   check the quality).
5. First Take after launch: picture and sound without a click on the output.
6. Take timing: the log line "started rolling N ms after the take".
7. Hotkeys after clicking a button, a slider and a LOOP pill.
8. Output placement with a scaled laptop panel and a 100% external display;
   **Identify**; pull the cable and plug it back.
9. **Span** across two outputs: canvas size, no border, no taskbar on top,
   Esc ends it.
10. Keep-awake: leave it paused 20 minutes with a short display-sleep setting.
11. Quit prompt with a clip on the output; closing the window; Alt+F4.
12. Sync roll with the Mac as main and the PC as backup, then the other way:
    Accept, media mirror (include a file with `?` or `"` in its name from the
    Mac), offset shown on both, how long it takes to settle.
13. Stream Deck plugin on Windows if a deck is there.
14. Installing the test `.msi` over 0.1.6: playlist and settings survive.

### Tools

- `tools/test-deck.sh build | start | two | stop`: test copies with their own
  state and ports, window titled "AVPlayback TEST".
- `tools/avp.mjs <port> <json|s|state|sleep:ms>…`: send commands, print state.
- `tools/synctest.mjs 3200 3300`: drive the main, print the backup's offset.
- `tools/verdicts.mjs <port>`: print every clip's format verdict.
- `streamdeck/test/fakedeck.js <port>`: the plugin against a stand-in deck.
- Both this app and RunTime build to `target/debug/app`: never stop a
  program by that name.
