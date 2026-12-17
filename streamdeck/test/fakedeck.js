// fakedeck.js [appPort] : stand in for the Stream Deck app, to test the plugin with no hardware.
//
// Starts the plugin the way Stream Deck does, puts one key of each kind on a page, presses them,
// and prints what the plugin drew on each key after every step. Needs an AVPlayback running on
// appPort (default 3200: `tools/test-deck.sh start`) with at least four clips, the fourth a long one.
// AVP_PLAIN_SOCKET=1 exercises the plugin's own socket (the path Stream Deck 6.5-7.0 takes).
// Writes keys.svg (every key picture) into the system temp folder.
"use strict";
const http = require("node:http");
const crypto = require("node:crypto");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const appPort = Number(process.argv[2] || 3200);
const path = require("node:path");
const PLUGIN = path.join(__dirname, "..", "com.avplayback.streamdeck.sdPlugin", "bin", "plugin.js");
const OUT = process.env.AVP_TEST_OUT || require("node:os").tmpdir();
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

// --- a WebSocket server just big enough for one plugin ---
let peer = null; const inbox = [];
const server = http.createServer();
server.on("upgrade", (req, sock) => {
  const accept = crypto.createHash("sha1").update(req.headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64");
  sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  peer = sock; let buf = Buffer.alloc(0);
  sock.on("data", (d) => {
    buf = Buffer.concat([buf, d]);
    for (;;) {
      if (buf.length < 2) return;
      let len = buf[1] & 0x7f, at = 2;
      if (len === 126) { if (buf.length < 4) return; len = buf.readUInt16BE(2); at = 4; }
      else if (len === 127) { if (buf.length < 10) return; len = Number(buf.readBigUInt64BE(2)); at = 10; }
      const masked = (buf[1] & 0x80) !== 0; const m = masked ? buf.subarray(at, at + 4) : null; if (masked) at += 4;
      if (buf.length < at + len) return;
      const body = Buffer.from(buf.subarray(at, at + len)); if (m) for (let i = 0; i < len; i++) body[i] ^= m[i & 3];
      const op = buf[0] & 0x0f; buf = buf.subarray(at + len);
      if (op === 1) inbox.push(JSON.parse(body.toString("utf8")));
    }
  });
  sock.on("error", () => {});
});
const tell = (obj) => {
  const body = Buffer.from(JSON.stringify(obj));
  const head = body.length < 126 ? Buffer.from([0x81, body.length]) : body.length < 65536 ? Buffer.from([0x81, 126, body.length >> 8, body.length & 255]) : null;
  peer.write(Buffer.concat([head, body]));
};

const KEYS = [
  ["k-take", "take", {}], ["k-pp", "playpause", {}], ["k-kill", "kill", {}], ["k-restart", "restart", {}],
  ["k-clip1", "clip", { clip: 1 }], ["k-clip4", "clip", { clip: 4, onPress: "take" }], ["k-clip2cue", "clip", { clip: 2, onPress: "cue" }],
  ["k-clip9", "clip", { clip: 9 }], ["k-next", "next", {}], ["k-prev", "prev", {}], ["k-last", "last", { seconds: 10 }],
  ["k-time", "time", {}], ["k-lock", "lock", {}],
];
const images = new Map(); let alerts = [];
function drain() {
  for (const m of inbox.splice(0)) {
    if (m.event === "setImage") images.set(m.context, decodeURIComponent(m.payload.image.replace("data:image/svg+xml;charset=utf8,", "")));
    else if (m.event === "showAlert") alerts.push(m.context);
    else if (m.event === "logMessage") console.log("   plugin log:", m.payload.message);
  }
}
const describe = (svg) => {
  const bg = (svg.match(/<rect width="144" height="144" rx="16" fill="([^"]+)"/) || [])[1];
  const frame = /stroke="#f2b134"/.test(svg) ? " +amber frame" : "";
  const texts = [...svg.matchAll(/<text[^>]*>([^<]*)<\/text>/g)].map((m) => m[1]).join(" | ");
  return `${bg}${frame}  ${texts}`;
};
function show(label, only) {
  drain();
  console.log(`\n== ${label}${alerts.length ? "   ALERTS: " + alerts.join(",") : ""}`); alerts = [];
  for (const [ctx] of KEYS) if (!only || only.includes(ctx)) console.log(`   ${ctx.padEnd(11)} ${images.has(ctx) ? describe(images.get(ctx)) : "(nothing drawn)"}`);
}
const press = (ctx) => { const k = KEYS.find((x) => x[0] === ctx); tell({ event: "keyDown", context: ctx, action: "com.avplayback.streamdeck." + k[1], device: "d", payload: { settings: k[2], coordinates: { column: 0, row: 0 }, isInMultiAction: false } }); };

server.listen(0, "127.0.0.1", async () => {
  const port = server.address().port;
  const child = spawn(process.execPath, [PLUGIN, "-port", String(port), "-pluginUUID", "PLUG", "-registerEvent", "registerPlugin", "-info", "{}"], { stdio: "inherit", env: process.env });
  for (let i = 0; i < 40 && !inbox.length; i++) await wait(50);
  console.log("socket:", process.env.AVP_PLAIN_SOCKET ? "plain (Node 20 path)" : "built-in", " first messages:", JSON.stringify(inbox.slice(0, 2)));
  inbox.length = 0;
  // Wrong address first: keys must say "no link" and a press must alert.
  tell({ event: "didReceiveGlobalSettings", payload: { settings: { host: "127.0.0.1", port: 3999 } } });
  for (const [ctx, action, settings] of KEYS) tell({ event: "willAppear", context: ctx, action: "com.avplayback.streamdeck." + action, device: "d", payload: { settings, coordinates: { column: 0, row: 0 }, isInMultiAction: false } });
  await wait(500); press("k-take"); await wait(200); show("no AVPlayback at the address (port 3999), TAKE pressed", ["k-take", "k-clip1", "k-time"]);
  tell({ event: "didReceiveGlobalSettings", payload: { settings: { host: "127.0.0.1", port: appPort } } });
  await wait(900); show("linked, nothing on the output");
  press("k-clip2cue"); await wait(400); show("pressed clip 2 (cue)", ["k-take", "k-clip2cue", "k-clip1"]);
  press("k-take"); await wait(1200); show("pressed TAKE", ["k-take", "k-pp", "k-kill", "k-clip2cue", "k-time"]);
  press("k-clip4"); await wait(2200); show("pressed clip 4 (take): a 90 s clip", ["k-clip4", "k-clip2cue", "k-time", "k-pp"]);
  press("k-clip2cue"); await wait(400); drain(); const snap = new Map(images);
  await wait(1600); show("two seconds later (countdown moved?)", ["k-time"]);
  press("k-pp"); await wait(500); show("pressed PAUSE", ["k-pp", "k-clip4", "k-time"]);
  await wait(1500); show("1.5 s later, still paused (countdown must hold)", ["k-time"]);
  press("k-pp"); await wait(400); press("k-last"); await wait(1500); show("resumed, pressed LAST 10", ["k-time", "k-pp"]);
  press("k-next"); await wait(300); press("k-prev"); await wait(300); press("k-prev"); await wait(300); show("next, prev, prev", ["k-take", "k-clip4"]);
  press("k-lock"); await wait(400); press("k-restart"); await wait(400); show("Show Lock on, then RESTART (blocked by the lock)", ["k-lock", "k-time"]);
  press("k-lock"); await wait(300); press("k-kill"); await wait(500); show("lock off, KILL");
  // every key picture, for looking at
  const cells = KEYS.map(([ctx], i) => `<g transform="translate(${(i % 5) * 156 + 12},${Math.floor(i / 5) * 156 + 12})">${snap.get(ctx).replace(/<svg[^>]*>/, "").replace("</svg>", "")}</g>`).join("");
  fs.writeFileSync(path.join(OUT, "keys.svg"), `<svg xmlns="http://www.w3.org/2000/svg" width="792" height="792" font-family="Arial, Helvetica, sans-serif"><rect width="792" height="792" fill="#000"/>${cells}</svg>`);
  child.kill(); server.close(); process.exit(0);
});
