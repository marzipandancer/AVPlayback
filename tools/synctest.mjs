// synctest.mjs [mainPort] [backupPort] : drive the main deck and print the gap
// between the two decks' playheads (backup minus main, ms; + = backup ahead).
const [mainPort = "3200", backupPort = "3300"] = process.argv.slice(2);
const now = () => performance.now();
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const mk = (port) => {
  const d = { port, ws: new WebSocket(`ws://127.0.0.1:${port}/ws`), samples: [], last: null };
  d.ws.onmessage = (e) => {
    const s = JSON.parse(e.data);
    d.last = s;
    const t = s.transport;
    d.samples.push({ at: now(), pos: t.positionMs, playing: t.playing, cur: t.current, seq: t.loadSeq, off: s.sync.offsetMs });
  };
  d.ready = new Promise((r) => (d.ws.onopen = r));
  d.send = (type, payload) => d.ws.send(JSON.stringify(payload === undefined ? { type } : { type, payload }));
  return d;
};
const A = mk(mainPort), B = mk(backupPort);
await Promise.all([A.ready, B.ready]);
await wait(300);
const name = (d) => { const c = d.last?.clips.find((c) => c.id === d.last.transport.current); return c ? c.name : "black"; };

// Position of deck d at time t, from the nearest sample at or before it
// (a playing deck's clock is carried forward at normal speed).
const posAt = (d, t) => {
  let s = null;
  for (let i = d.samples.length - 1; i >= 0; i--) if (d.samples[i].at <= t) { s = d.samples[i]; break; }
  if (!s || t - s.at > 600) return null;
  return { pos: s.pos + (s.playing ? t - s.at : 0), s };
};

// Watch for `ms`, printing the gap in bins.
const watch = async (label, ms, bin = 500) => {
  const t0 = now();
  console.log(`\n== ${label}`);
  let line = [];
  for (let t = t0 + bin; t <= t0 + ms + 1; t += bin) {
    await wait(Math.max(0, t - now()));
    // every backup sample in this bin, against the main at the same instant
    const gaps = [];
    for (const s of B.samples) {
      if (s.at <= t - bin || s.at > t) continue;
      const a = posAt(A, s.at);
      if (!a || a.s.cur === null || s.cur === null || a.s.playing !== s.playing) continue;
      gaps.push(s.pos - a.pos);
    }
    const a = posAt(A, now()), b = posAt(B, now());
    const mean = gaps.length ? gaps.reduce((x, y) => x + y, 0) / gaps.length : null;
    const spread = gaps.length ? Math.max(...gaps) - Math.min(...gaps) : 0;
    line.push(
      `  +${((t - t0) / 1000).toFixed(1)}s  main ${name(A)} ${a ? Math.round(a.pos) : "?"}${a?.s.playing ? "▶" : "■"}  backup ${name(B)} ${b ? Math.round(b.pos) : "?"}${b?.s.playing ? "▶" : "■"}  gap ${mean === null ? "  n/a" : (mean >= 0 ? "+" : "") + mean.toFixed(0).padStart(3)} ms (n=${gaps.length}, spread ${spread.toFixed(0)})  backup's own readout ${B.last?.sync.offsetMs ?? "—"}`
    );
  }
  console.log(line.join("\n"));
};

const steps = {
  async take() {
    A.send("selectIndex", { index: 3 });
    await wait(2500);
    A.send("take", { id: null });
    await watch("TAKE tc_gop10 (cued 2.5 s before, keyframes every 10 s)", 8000);
  },
  async pause() {
    A.send("setPlaying", { playing: false });
    await watch("PAUSE", 1500);
    A.send("setPlaying", { playing: true });
    await watch("RESUME", 5000);
  },
  async jump() {
    A.send("jump", { deltaMs: 30000 });
    await watch("JUMP +30 s while rolling (lands mid-GOP)", 7000);
  },
  async restart() {
    A.send("restart");
    await watch("RESTART while rolling", 5000);
  },
  async uncued() {
    A.send("takeIndex", { index: 1 });
    await watch("TAKE short_b by number (not cued on either deck)", 5000);
  },
  async gop1() {
    A.send("selectIndex", { index: 4 });
    await wait(2500);
    A.send("take", { id: null });
    await watch("TAKE tc_gop1 (keyframes every 1 s)", 5000);
    A.send("jump", { deltaMs: 30000 });
    await watch("JUMP +30 s on tc_gop1", 5000);
  },
  async long() {
    A.send("selectIndex", { index: 3 });
    await wait(2500);
    A.send("take", { id: null });
    await watch("TAKE tc_gop10 and let it run 60 s", 60000, 5000);
  },
  async kill() {
    A.send("kill");
    await wait(600);
    console.log(`\n== KILL  main ${name(A)}  backup ${name(B)}`);
  },
};
const want = process.env.STEPS ? process.env.STEPS.split(",") : ["take", "pause", "jump", "restart", "uncued", "gop1", "kill"];
for (const w of want) await steps[w]();
A.ws.close(); B.ws.close();
