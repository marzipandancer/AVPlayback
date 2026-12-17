// Tiny test driver: node avp.mjs <port> <cmd-json|state|sleep:ms|watch:ms> ...
const [port, ...steps] = process.argv.slice(2);
const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`);
let last = null;
ws.onmessage = (e) => { last = JSON.parse(e.data); };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const brief = (s) => {
  const t = s.transport;
  const cur = s.clips.find((c) => c.id === t.current);
  const sel = s.clips.find((c) => c.id === s.selected);
  return {
    cur: cur ? cur.name : null, playing: t.playing, pos: Math.round(t.positionMs), dur: Math.round(t.durationMs),
    loadSeq: t.loadSeq, seekSeq: t.seekSeq, err: t.error, cued: sel ? sel.name : null, endMode: s.endMode,
    clips: s.clips.map((c) => `${c.name}${c.missing ? "(missing)" : ""}${c.durationMs === null ? "(?)" : c.durationMs <= 0 ? "(bad)" : ""}${c.loop ? "(loop)" : ""}${c.outMs !== null || c.inMs > 0 ? `[${Math.round(c.inMs)}-${c.outMs === null ? "end" : Math.round(c.outMs)}]` : ""}`).join(", "),
    lock: s.showLock, denied: s.lockDenied, outputOpen: s.outputOpen, alerts: s.alerts.map((a) => a.key + ": " + a.text.slice(0, 90)),
    sync: { follower: s.sync.follower, linked: s.sync.linked, mirror: s.sync.mirror, backup: s.sync.backup, main: s.sync.main, offsetMs: s.sync.offsetMs, ownSaved: s.sync.ownSaved, peers: s.sync.peers.map((p) => `${p.name}@${p.addr} v${p.version}`) },
    monitors: s.monitors.map((m, i) => `${i + 1}:${m.name} ${m.width}x${m.height}@${m.x},${m.y}${m.primary ? " primary" : ""}`), selMon: s.selectedMonitor, key: s.monitorKey, span: s.span,
  };
};
ws.onopen = async () => {
  await wait(150);
  for (const step of steps) {
    if (step === "state") console.log(JSON.stringify(brief(last), null, 1));
    else if (step === "pos") { const t = last.transport; console.log(`${Date.now()} playing=${t.playing} pos=${t.positionMs.toFixed(0)} cur=${t.current}`); }
    else if (step.startsWith("sleep:")) await wait(Number(step.slice(6)));
    else if (step.startsWith("s:") || step === "s") { const x = brief(last); console.log(`${(step.slice(2) || "").padEnd(34)} cur=${x.cur} playing=${x.playing} pos=${x.pos} cued=${x.cued} seq=${x.loadSeq}${x.err ? " ERR=" + x.err : ""}${x.lock ? " LOCK" : ""}${x.denied ? " denied" : ""}${last.quitPrompt ? " QUITPROMPT" : ""}${x.alerts.length ? " alerts=" + JSON.stringify(x.alerts) : ""}`); }
    else if (step === "raw") console.log(JSON.stringify(last));
    else { ws.send(step); await wait(120); }
  }
  done = true; ws.close();
};
let done = false; ws.onerror = (e) => { if (!done) { console.error("ws error", e.message || e); process.exit(1); } };
