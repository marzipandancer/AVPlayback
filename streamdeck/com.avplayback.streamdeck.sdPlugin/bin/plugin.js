// AVPlayback for Stream Deck.
//
// Stream Deck starts this file in its own Node.js and hands it a local
// WebSocket port. The plugin holds a second WebSocket to AVPlayback's
// built-in server (the same one the web remote uses: ws://<deck>:3100/ws),
// where every message in is the app's whole state and every message out is
// one command. Keys are drawn from that state, so they are a tally as well
// as buttons: the clip on program is red, the cued clip has an amber frame,
// the countdown turns amber at 30 seconds and red at 10.
//
// No dependencies and no build step: this file is the plugin.

"use strict";

const net = require("node:net");
const crypto = require("node:crypto");

// ---------------------------------------------------------------------------
// A WebSocket client small enough to read. Stream Deck 7.1+ runs plugins on
// a Node.js that has one built in; 6.5–7.0 run Node 20, which doesn't.
// Text frames only, which is all either side of this plugin speaks.
// ---------------------------------------------------------------------------

class MiniSocket {
  constructor(url) {
    this.readyState = 0;
    this.onopen = this.onmessage = this.onclose = this.onerror = null;
    const u = new URL(url);
    const key = crypto.randomBytes(16).toString("base64");
    this.buf = Buffer.alloc(0);
    this.parts = [];
    this.upgraded = false;
    this.sock = net.connect({ host: u.hostname, port: Number(u.port) || 80 });
    this.sock.setNoDelay(true);
    this.sock.on("connect", () => {
      this.sock.write(
        `GET ${u.pathname || "/"}${u.search} HTTP/1.1\r\nHost: ${u.host}\r\nUpgrade: websocket\r\n` +
          `Connection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`
      );
    });
    this.sock.on("data", (d) => this.feed(d));
    this.sock.on("error", (e) => this.onerror && this.onerror(e));
    this.sock.on("close", () => {
      const was = this.readyState;
      this.readyState = 3;
      if (was !== 3 && this.onclose) this.onclose();
    });
  }

  feed(data) {
    this.buf = Buffer.concat([this.buf, data]);
    if (!this.upgraded) {
      const end = this.buf.indexOf("\r\n\r\n");
      if (end < 0) return;
      const head = this.buf.subarray(0, end).toString("latin1");
      this.buf = this.buf.subarray(end + 4);
      if (!/^HTTP\/1\.1 101/.test(head)) {
        this.sock.destroy(new Error("not a WebSocket server"));
        return;
      }
      this.upgraded = true;
      this.readyState = 1;
      if (this.onopen) this.onopen();
    }
    for (;;) {
      if (this.buf.length < 2) return;
      const fin = (this.buf[0] & 0x80) !== 0;
      const op = this.buf[0] & 0x0f;
      const masked = (this.buf[1] & 0x80) !== 0;
      let len = this.buf[1] & 0x7f;
      let at = 2;
      if (len === 126) {
        if (this.buf.length < 4) return;
        len = this.buf.readUInt16BE(2);
        at = 4;
      } else if (len === 127) {
        if (this.buf.length < 10) return;
        len = Number(this.buf.readBigUInt64BE(2));
        at = 10;
      }
      const maskAt = at;
      if (masked) at += 4;
      if (this.buf.length < at + len) return;
      let body = this.buf.subarray(at, at + len);
      if (masked) {
        const m = this.buf.subarray(maskAt, maskAt + 4);
        body = Buffer.from(body.map((b, i) => b ^ m[i & 3]));
      }
      this.buf = this.buf.subarray(at + len);
      if (op === 0x8) {
        this.close();
        return;
      } else if (op === 0x9) {
        this.frame(0xa, body); // ping → pong
      } else if (op === 0x1 || op === 0x0) {
        this.parts.push(body);
        if (fin) {
          const text = Buffer.concat(this.parts).toString("utf8");
          this.parts = [];
          if (this.onmessage) this.onmessage({ data: text });
        }
      }
    }
  }

  frame(op, body) {
    if (this.readyState !== 1) return;
    const len = body.length;
    const head =
      len < 126
        ? Buffer.from([0x80 | op, 0x80 | len])
        : len < 65536
        ? Buffer.from([0x80 | op, 0x80 | 126, len >> 8, len & 0xff])
        : Buffer.concat([Buffer.from([0x80 | op, 0x80 | 127]), bigLen(len)]);
    // A client must mask what it sends.
    const mask = crypto.randomBytes(4);
    const out = Buffer.alloc(len);
    for (let i = 0; i < len; i++) out[i] = body[i] ^ mask[i & 3];
    this.sock.write(Buffer.concat([head, mask, out]));
  }

  send(text) {
    this.frame(0x1, Buffer.from(String(text), "utf8"));
  }

  close() {
    if (this.readyState === 3) return;
    const was = this.readyState;
    this.readyState = 3;
    this.sock.destroy();
    if (was !== 3 && this.onclose) this.onclose();
  }
}

function bigLen(n) {
  const b = Buffer.alloc(8);
  b.writeBigUInt64BE(BigInt(n));
  return b;
}

const Socket =
  typeof globalThis.WebSocket === "function" && !process.env.AVP_PLAIN_SOCKET
    ? globalThis.WebSocket
    : MiniSocket;

// ---------------------------------------------------------------------------
// Stream Deck side
// ---------------------------------------------------------------------------

const arg = (name) => {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
};
const sdPort = arg("-port");
const pluginUUID = arg("-pluginUUID");
const registerEvent = arg("-registerEvent");
const PREFIX = "com.avplayback.streamdeck.";

/** context → { action, settings } for every key of ours on any page. */
const keys = new Map();
/** context → what the key was last drawn as, so nothing is sent twice. */
const drawn = new Map();
let globalSettings = { host: "127.0.0.1", port: 3100 };

let sd = null;
const toDeck = (obj) => {
  if (sd && sd.readyState === 1) sd.send(JSON.stringify(obj));
};
const log = (message) => toDeck({ event: "logMessage", payload: { message } });

function connectStreamDeck() {
  sd = new Socket(`ws://127.0.0.1:${sdPort}`);
  sd.onopen = () => {
    sd.send(JSON.stringify({ event: registerEvent, uuid: pluginUUID }));
    toDeck({ event: "getGlobalSettings", context: pluginUUID });
  };
  sd.onmessage = (e) => {
    let msg;
    try {
      msg = JSON.parse(e.data);
    } catch {
      return;
    }
    onStreamDeck(msg);
  };
  // Stream Deck went away: so do we. It starts the plugin again itself.
  sd.onclose = () => process.exit(0);
  sd.onerror = () => {};
}

function onStreamDeck(msg) {
  const { event, context, action, payload } = msg;
  switch (event) {
    case "willAppear":
      keys.set(context, { action: String(action).replace(PREFIX, ""), settings: payload.settings || {} });
      drawn.delete(context);
      draw(context);
      break;
    case "willDisappear":
      keys.delete(context);
      drawn.delete(context);
      break;
    case "didReceiveSettings":
      if (keys.has(context)) {
        keys.get(context).settings = payload.settings || {};
        draw(context);
      }
      break;
    case "didReceiveGlobalSettings": {
      const s = payload.settings || {};
      const next = {
        host: String(s.host || "127.0.0.1").trim() || "127.0.0.1",
        port: Number(s.port) > 0 ? Number(s.port) : 3100,
      };
      const moved = next.host !== globalSettings.host || next.port !== globalSettings.port;
      globalSettings = next;
      if (moved || !app) connectApp();
      break;
    }
    case "keyDown":
      press(context, payload);
      break;
    // The settings page is open on a key: keep its status line current.
    case "propertyInspectorDidAppear":
      inspector = { context, action };
      tellInspector(context, action);
      break;
    case "propertyInspectorDidDisappear":
      inspector = null;
      break;
    case "sendToPlugin":
      inspector = { context, action };
      // The settings page changed the deck's address: read it again.
      if (payload && payload.ask === "reload") toDeck({ event: "getGlobalSettings", context: pluginUUID });
      tellInspector(context, action);
      break;
    default:
      break;
  }
}

let inspector = null;
let wasLinked = false;

/** The settings page shows whether the app is reachable. */
function tellInspector(context, action) {
  toDeck({
    event: "sendToPropertyInspector",
    context,
    action,
    payload: {
      linked: !!state,
      name: state ? state.sync && state.sync.name : null,
      version: state ? state.version : null,
      clips: state ? state.clips.map((c) => c.name) : [],
      address: `${globalSettings.host}:${globalSettings.port}`,
    },
  });
}

// ---------------------------------------------------------------------------
// AVPlayback side
// ---------------------------------------------------------------------------

let app = null;
let state = null;
let stateAt = 0;
let retry = null;

function connectApp() {
  clearTimeout(retry);
  if (app) {
    app.onclose = null;
    app.close();
  }
  const { host, port } = globalSettings;
  const sock = new Socket(`ws://${host}:${port}/ws`);
  app = sock;
  sock.onmessage = (e) => {
    try {
      state = JSON.parse(e.data);
      stateAt = Date.now();
    } catch {
      return;
    }
    drawAll();
  };
  sock.onerror = () => {};
  sock.onclose = () => {
    if (app !== sock) return;
    if (state) log(`lost AVPlayback at ${host}:${port}`);
    state = null;
    drawAll();
    retry = setTimeout(connectApp, 1500);
  };
}

const send = (type, payload) => {
  if (!app || app.readyState !== 1 || !state) return false;
  app.send(JSON.stringify(payload === undefined ? { type } : { type, payload }));
  return true;
};

// ---------------------------------------------------------------------------
// What each key does
// ---------------------------------------------------------------------------

const clipNumber = (settings) => Math.max(1, Math.round(Number(settings.clip) || 1));

function press(context, payload) {
  const key = keys.get(context);
  if (!key) return;
  const settings = (payload && payload.settings) || key.settings;
  let ok;
  switch (key.action) {
    case "take":
      ok = send("take", { id: null });
      break;
    case "playpause":
      ok = send("playPause");
      break;
    case "kill":
      ok = send("kill");
      break;
    case "restart":
      ok = !state || !state.showLock ? send("restart") : false;
      break;
    case "next":
      ok = send("selectDelta", { delta: 1 });
      break;
    case "prev":
      ok = send("selectDelta", { delta: -1 });
      break;
    case "clip": {
      const index = clipNumber(settings) - 1;
      ok = send(settings.onPress === "cue" ? "selectIndex" : "takeIndex", { index });
      break;
    }
    case "last":
      ok = state && state.showLock ? false : send("jumpToEnd", { offsetMs: Math.max(1, Number(settings.seconds) || 30) * 1000 });
      break;
    case "lock":
      ok = send("setShowLock", { enabled: !(state && state.showLock) });
      break;
    case "time":
      ok = true; // a display, not a button
      break;
    default:
      ok = false;
  }
  // A press that went nowhere must not look like one that worked.
  if (!ok) toDeck({ event: "showAlert", context });
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

const esc = (s) =>
  String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;" }[c]));

/** Break a clip name over up to three lines of about eleven characters. */
function wrap(name, width = 11, lines = 3) {
  const words = String(name).replace(/[_.]+/g, " ").trim().split(/\s+/);
  const out = [];
  let line = "";
  for (let w of words) {
    while (w.length > width) {
      if (line) {
        out.push(line);
        line = "";
      }
      out.push(w.slice(0, width));
      w = w.slice(width);
    }
    if ((line + " " + w).trim().length > width) {
      out.push(line);
      line = w;
    } else {
      line = (line + " " + w).trim();
    }
  }
  if (line) out.push(line);
  if (out.length > lines) {
    out.length = lines;
    out[lines - 1] = out[lines - 1].slice(0, width - 1) + "…";
  }
  return out;
}

function svg({ bg, frame, lines, corner, foot, fg = "#ffffff" }) {
  const n = lines.length;
  const size = lines.reduce((s, l) => Math.min(s, l.size || 26), 99);
  const step = size * 1.16;
  const y0 = 72 - ((n - 1) * step) / 2 + size * 0.35 + (foot ? -8 : 0) + (corner ? 6 : 0);
  const text = lines
    .map(
      (l, i) =>
        `<text x="72" y="${(y0 + i * step).toFixed(1)}" font-size="${l.size || 26}" fill="${l.fill || fg}" ` +
        `font-weight="bold" text-anchor="middle">${esc(l.text)}</text>`
    )
    .join("");
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144" font-family="Arial, Helvetica, sans-serif">` +
    `<rect width="144" height="144" rx="16" fill="${bg}"/>` +
    (frame ? `<rect x="5" y="5" width="134" height="134" rx="12" fill="none" stroke="${frame}" stroke-width="8"/>` : "") +
    (corner ? `<text x="16" y="32" font-size="22" fill="${fg}" opacity="0.8" font-weight="bold">${esc(corner)}</text>` : "") +
    text +
    (foot ? `<text x="72" y="128" font-size="17" fill="${fg}" opacity="0.85" text-anchor="middle">${esc(foot)}</text>` : "") +
    `</svg>`
  );
}

const clock = (ms) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const two = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${two(m)}:${two(s % 60)}` : `${two(m)}:${two(s % 60)}`;
};

/** Where the playhead is now, and where this pass of the clip ends. */
function playhead() {
  const t = state.transport;
  const clip = t.current ? state.clips.find((c) => c.id === t.current) : null;
  if (!clip) return null;
  const pos = t.positionMs + (t.playing ? Date.now() - stateAt : 0);
  const out = clip.outMs != null && !t.ignoreOut ? clip.outMs : t.durationMs;
  const start = clip.inMs || 0;
  return { clip, pos: Math.min(pos, out || pos), start, out, playing: t.playing };
}

const OFFLINE = { bg: "#1b1b1b", fg: "#777777" };

function look(key) {
  const a = key.action;
  const s = key.settings;
  if (!state) {
    const label = { take: "TAKE", playpause: "PAUSE", kill: "KILL", restart: "RESTART", next: "NEXT", prev: "PREV",
      clip: `CLIP ${clipNumber(s)}`, last: `LAST ${Number(s.seconds) || 30}`, lock: "LOCK", time: "--:--" }[a] || a;
    return { ...OFFLINE, lines: [{ text: label, size: label.length > 6 ? 22 : 28 }], foot: "no link" };
  }
  const t = state.transport;
  const cued = state.selected ? state.clips.find((c) => c.id === state.selected) : null;
  const onProgram = t.current ? state.clips.find((c) => c.id === t.current) : null;
  switch (a) {
    case "take":
      return cued
        ? { bg: "#1d7a2e", lines: [{ text: "TAKE", size: 38 }], foot: wrap(cued.name, 14, 1)[0] }
        : { bg: "#173d1f", fg: "#9db8a2", lines: [{ text: "TAKE", size: 38 }], foot: "nothing cued" };
    case "playpause":
      if (!onProgram) return { bg: "#2a2a2a", fg: "#8a8a8a", lines: [{ text: "PAUSE", size: 30 }] };
      return t.playing
        ? { bg: "#b07a00", lines: [{ text: "PAUSE", size: 32 }] }
        : { bg: "#1f5fa8", lines: [{ text: "RESUME", size: 28 }], foot: "paused" };
    case "kill":
      return onProgram
        ? { bg: "#b3261e", lines: [{ text: "KILL", size: 40 }] }
        : { bg: "#3a1512", fg: "#b08a86", lines: [{ text: "KILL", size: 40 }], foot: "black" };
    // Show Lock blocks restarts and jumps in the app: the key says so
    // instead of looking live and doing nothing.
    case "restart":
      if (state.showLock) return { bg: "#26292e", fg: "#8a8f96", lines: [{ text: "RESTART", size: 24 }], foot: "locked" };
      return { bg: "#3a3f46", fg: onProgram ? "#ffffff" : "#8a8f96", lines: [{ text: "RESTART", size: 24 }] };
    case "next":
      return { bg: "#3a3f46", lines: [{ text: "CUE", size: 24 }, { text: "NEXT ▼", size: 24 }] };
    case "prev":
      return { bg: "#3a3f46", lines: [{ text: "CUE", size: 24 }, { text: "PREV ▲", size: 24 }] };
    case "last": {
      const n = Number(s.seconds) || 30;
      if (state.showLock) return { bg: "#26292e", fg: "#8a8f96", lines: [{ text: "LAST", size: 26 }, { text: String(n), size: 26 }], foot: "locked" };
      return { bg: "#3a3f46", fg: onProgram ? "#ffffff" : "#8a8f96", lines: [{ text: "LAST", size: 26 }, { text: String(n), size: 26 }] };
    }
    case "lock":
      return state.showLock
        ? { bg: "#b07a00", lines: [{ text: "SHOW", size: 26 }, { text: "LOCKED", size: 26 }] }
        : { bg: "#3a3f46", lines: [{ text: "SHOW", size: 26 }, { text: "LOCK", size: 26 }], foot: "off" };
    case "clip": {
      const n = clipNumber(s);
      const clip = state.clips[n - 1];
      if (!clip) return { bg: "#1b1b1b", fg: "#777777", corner: String(n), lines: [{ text: "empty", size: 22 }] };
      const lines = wrap(clip.name).map((text) => ({ text, size: 23 }));
      const bad = clip.missing || (clip.durationMs !== null && clip.durationMs <= 0);
      const live = onProgram && onProgram.id === clip.id;
      return {
        bg: live ? (t.playing ? "#c0281f" : "#6e1c17") : "#2b3036",
        frame: cued && cued.id === clip.id ? "#f2b134" : null,
        fg: bad ? "#f2b134" : "#ffffff",
        corner: String(n),
        lines,
        foot: bad ? (clip.missing ? "missing" : "won't play") : live ? (t.playing ? "ON AIR" : "paused") : s.onPress === "cue" ? "cue" : null,
      };
    }
    case "time": {
      const p = playhead();
      if (!p || !p.out) return { bg: "#000000", fg: "#777777", lines: [{ text: "--:--", size: 40 }], foot: "remaining" };
      const elapsed = s.show === "elapsed";
      const left = p.out - p.pos;
      const fill = !p.playing ? "#9aa3ad" : left <= 10000 ? "#ff5a4d" : left <= 30000 ? "#f2b134" : "#ffffff";
      const text = clock(elapsed ? p.pos - p.start : left);
      return { bg: "#000000", lines: [{ text, size: text.length > 5 ? 30 : 42, fill }], foot: elapsed ? "elapsed" : "remaining" };
    }
    default:
      return { bg: "#1b1b1b", lines: [{ text: a, size: 20 }] };
  }
}

function draw(context) {
  const key = keys.get(context);
  if (!key) return;
  const image = svg(look(key));
  if (drawn.get(context) === image) return;
  drawn.set(context, image);
  toDeck({
    event: "setImage",
    context,
    payload: { image: "data:image/svg+xml;charset=utf8," + encodeURIComponent(image), target: 0 },
  });
}

function drawAll() {
  for (const context of keys.keys()) draw(context);
  if (inspector && wasLinked !== !!state) tellInspector(inspector.context, inspector.action);
  wasLinked = !!state;
}

// The countdown moves without any news from the app.
setInterval(() => {
  if (!state || !state.transport.playing) return;
  for (const [context, key] of keys) if (key.action === "time") draw(context);
}, 200);

if (sdPort && pluginUUID && registerEvent) {
  connectStreamDeck();
  connectApp();
} else {
  console.error("This file is started by Stream Deck, which passes -port, -pluginUUID and -registerEvent.");
  process.exit(1);
}
