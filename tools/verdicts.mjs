// verdicts.mjs <port> : print each clip's file facts and verdict.
const ws = new WebSocket(`ws://127.0.0.1:${process.argv[2]}/ws`);
ws.onmessage = (e) => {
  const msg = JSON.parse(e.data);
  const st = msg.state ?? msg.payload?.state ?? msg;
  if (!st.clips) return;
  console.log(`ffmpeg: ${st.ffmpeg}   formats: ${st.formats ? st.formats.engine : "none"}   convert: ${JSON.stringify(st.convert)}`);
  for (const c of st.clips) {
    const m = c.media;
    console.log(`\n${c.id} ${c.path.split("/").pop()}  dur=${c.durationMs}  in=${c.inMs} out=${c.outMs}`);
    if (!m) { console.log("   (no media info)"); continue; }
    console.log(`   ${m.container} | ${m.video ? m.video.label + " " + m.video.detail : "-"} | ${m.audio ? m.audio.label + " " + m.audio.detail : "-"} | gop=${m.gopS?.toFixed?.(2)} sound=${m.sound} odd=${m.oddVariant} ilace=${m.interlaced}`);
    console.log(`   VERDICT ${m.verdict}  fix=${m.fix}`);
    for (const r of m.reasons) console.log(`     - ${r}`);
    if (m.tip) console.log(`     tip: ${m.tip}`);
  }
  if (process.argv[3] === "formats") console.log(JSON.stringify(st.formats, null, 1));
  ws.close();
};
