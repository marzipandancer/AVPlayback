# AVPlayback for Stream Deck

Keys that run an AVPlayback deck straight from a Stream Deck, with no
Companion in between. The keys are a tally as well as buttons: they are
drawn from the app's live state.

| Key | What it does | What it shows |
|---|---|---|
| **Take** | Puts the cued clip on the output | The cued clip's name |
| **Pause / Resume** | Holds the picture, or carries on | PAUSE (amber) while playing, RESUME (blue) while paused |
| **Kill** | Cuts to black | Bright red while a clip is on the output |
| **Restart** | Plays the clip on the output from its start | |
| **Clip** | Takes (or cues) clip number N | The clip's name; red and ON AIR while it is on the output; an amber frame while it is cued; "won't play" or "missing" in amber |
| **Cue Next / Cue Previous** | Moves the cue | |
| **Last Seconds** | Jumps to the last N seconds (default 30) | |
| **Time Remaining** | Nothing: it is a display | Countdown, amber in the last 30 s, red in the last 10 (or time elapsed) |
| **Show Lock** | Switches Show Lock | LOCKED in amber while it is on |

A key that has no link to AVPlayback is grey and says **no link**; pressing
it shows Stream Deck's yellow warning triangle rather than doing nothing
silently.

## Install

1. Double-click `com.avplayback.streamdeck.streamDeckPlugin`. Stream Deck
   asks whether to install it. (Stream Deck 6.5 or newer, Mac or Windows.)
2. Drag keys from the **AVPlayback** group onto a page.
3. Select any AVPlayback key. Under **AVPlayback deck (all keys)**, leave the
   address at `127.0.0.1` if AVPlayback runs on the same computer, or type
   the **Server IP** shown at the bottom of the AVPlayback window. The status
   line turns green when it is connected. One address serves every key.

To control a main deck and its backup together, point the keys at the main:
it passes every cue, take and pause to its backup itself.

## Rebuild

```bash
./build.sh
```

`bin/plugin.js` is the whole plugin: no dependencies and no build step. It
talks to AVPlayback's own server (`ws://<address>:3100/ws`), the same one the
web remote uses.

## What has been tested

Against a stand-in for the Stream Deck app (registration, every key press,
every key picture, a wrong address, losing the link) with both the built-in
socket of current Stream Deck versions and the plugin's own for 6.5 to 7.0,
and with Elgato's validator. **Not yet on a real Stream Deck.**
