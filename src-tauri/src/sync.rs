//! Built-in Simple Sync.
//!
//! Every PlayBack instance beacons its presence over UDP broadcast; every
//! instance listens and keeps a peer list in state. The operator picks one
//! peer as the backup deck, and the main deck opens a websocket to it. Once
//! the backup's operator accepts, the main mirrors its playlist and every
//! show command (take/kill/pause/seek/cue, addressed by content fingerprint
//! so clip ids and row order never need to match) and sends its playhead
//! five times a second. The backup applies commands like local ones but
//! never re-forwards, and its output chases the main's playhead by nudging
//! its own playback speed: if a deck has to move, it is the backup.

use futures_util::{SinkExt, StreamExt};
use sha2::Digest;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

use crate::state::{self, BackupInfo, Peer, Shared, SyncClipMeta};

pub const BEACON_PORT: u16 = 3101;
const BEACON_INTERVAL: Duration = Duration::from_secs(2);
const PEER_TIMEOUT: Duration = Duration::from_secs(7);
/// How often the main deck sends its playhead to the backup.
const CLOCK_INTERVAL: Duration = Duration::from_millis(200);
/// The main pings the backup this often to time the network and to notice
/// a dead link (a pulled cable does not close a TCP connection by itself).
const PING_INTERVAL: Duration = Duration::from_secs(1);
const LINK_TIMEOUT: Duration = Duration::from_secs(5);

/// Stable per-process id so an instance can ignore its own beacons.
fn instance_id() -> u64 {
    use std::sync::OnceLock;
    static ID: OnceLock<u64> = OnceLock::new();
    *ID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        (std::process::id() as u64) << 32 | nanos
    })
}

pub fn deck_name() -> String {
    // Test aid: two decks on one machine need different names.
    if let Ok(n) = std::env::var("PLAYBACK_NAME") {
        if !n.trim().is_empty() {
            return n.trim().to_string();
        }
    }
    let n = gethostname::gethostname().to_string_lossy().into_owned();
    let n = n.trim_end_matches(".local").to_string();
    if n.is_empty() { "AVPlayback".into() } else { n }
}

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(beacon_sender(app.clone()));
    tauri::async_runtime::spawn(beacon_listener(app.clone()));
    tauri::async_runtime::spawn(clock_sender(app.clone()));
    start_mirror_worker(app.clone());
    restart_follower(app);
}

/// Five times a second, send the main deck's playhead to the linked backup
/// so its output can chase (see Command::SyncClock). Mirrored commands alone
/// leave the backup behind by its own media start latency, and then each
/// deck's video element free-runs, so decks drift. The message also says
/// which clip is up and whether it is rolling, which is how a backup that
/// joins late, or missed a command, catches up.
async fn clock_sender(app: AppHandle) {
    let mut tick = tokio::time::interval(CLOCK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let shared = app.state::<Shared>();
        if shared.sync_tx.lock().unwrap().is_none() {
            continue;
        }
        let latency = (*shared.rtt_ms.lock().unwrap() / 2.0).clamp(0.0, 250.0);
        let msg: Option<String> = {
            let mut st = shared.st();
            if !st.sync.backup.as_ref().map(|b| b.accepted).unwrap_or(false) {
                None
            } else {
                st.transport.rebase();
                let index = st
                    .transport
                    .current
                    .as_ref()
                    .and_then(|id| st.clips.iter().position(|c| c.id == *id));
                let mut payload = match index {
                    Some(i) => state::clip_ref(&shared, &st, i),
                    // Black.
                    None => serde_json::json!({ "fp": null, "index": null }),
                };
                payload["positionMs"] = serde_json::json!(st.transport.position_ms);
                payload["playing"] = serde_json::json!(st.transport.playing);
                payload["rolling"] = serde_json::json!(st.transport.rolling);
                payload["latencyMs"] = serde_json::json!(latency);
                Some(serde_json::json!({ "type": "syncClock", "payload": payload }).to_string())
            }
        };
        if let Some(msg) = msg {
            let tx = shared.sync_tx.lock().unwrap();
            if let Some(tx) = &*tx {
                let _ = tx.send(msg);
            }
        }
    }
}

/// Every address a beacon should go to: the limited broadcast, loopback
/// (same-machine instances), and each network port's own broadcast address.
/// A show machine usually has more than one network (control LAN, Wi-Fi,
/// a direct cable to the backup); the limited broadcast alone only leaves
/// by one of them.
fn beacon_targets() -> Vec<std::net::Ipv4Addr> {
    let mut out = vec![
        std::net::Ipv4Addr::BROADCAST,
        std::net::Ipv4Addr::LOCALHOST,
    ];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if i.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = i.addr {
                let b = v4.broadcast.unwrap_or_else(|| {
                    let ip = u32::from(v4.ip);
                    let mask = u32::from(v4.netmask);
                    std::net::Ipv4Addr::from(ip | !mask)
                });
                if !out.contains(&b) {
                    out.push(b);
                }
            }
        }
    }
    out
}

async fn beacon_sender(app: AppHandle) {
    let Ok(sock) = tokio::net::UdpSocket::bind("0.0.0.0:0").await else {
        crate::log::line("sync", "could not open the beacon sender socket");
        return;
    };
    let _ = sock.set_broadcast(true);
    let name = deck_name();
    loop {
        let (port, version) = {
            let shared = app.state::<Shared>();
            let st = shared.st();
            (st.network.port, st.version.clone())
        };
        let msg = serde_json::json!({
            "app": "playback",
            "id": instance_id(),
            "name": name,
            "port": port,
            "v": version,
        })
        .to_string();
        for ip in beacon_targets() {
            let _ = sock.send_to(msg.as_bytes(), (ip, BEACON_PORT)).await;
        }
        prune_peers(&app);
        tokio::time::sleep(BEACON_INTERVAL).await;
    }
}

/// Listen for peer beacons. REUSEADDR/REUSEPORT so a main and a backup on
/// the same machine (or a dev pair) can both listen.
async fn beacon_listener(app: AppHandle) {
    let sock = match reusable_udp(BEACON_PORT) {
        Ok(s) => s,
        Err(e) => {
            state::set_alert(
                &app,
                "beacon",
                Some((
                    "warn",
                    format!(
                        "Other decks can't be found automatically (port {BEACON_PORT} is in use: {e}). Backup Sync still works if you type the other deck's address."
                    ),
                )),
            );
            return;
        }
    };
    let mut buf = [0u8; 512];
    loop {
        let Ok((n, src)) = sock.recv_from(&mut buf).await else { continue };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else { continue };
        if v.get("app").and_then(|a| a.as_str()) != Some("playback") {
            continue;
        }
        let Some(id) = v.get("id").and_then(|i| i.as_u64()) else { continue };
        if id == instance_id() {
            continue;
        }
        let Some(port) = v.get("port").and_then(|p| p.as_u64()) else { continue };
        let name = v
            .get("name")
            .and_then(|s| s.as_str())
            .unwrap_or("AVPlayback")
            .trim_end_matches(".local")
            .to_string();
        let version = v.get("v").and_then(|s| s.as_str()).map(str::to_string);
        let addr = format!("{}:{}", src.ip(), port);
        let is_loopback = src.ip().is_loopback();

        let changed = {
            let shared = app.state::<Shared>();
            let mut st = shared.st();
            match st.sync.peers.iter_mut().find(|p| p.id == id) {
                Some(p) => {
                    p.last_seen = Instant::now();
                    let mut c = false;
                    if p.name != name {
                        p.name = name;
                        c = true;
                    }
                    if p.version != version {
                        p.version = version;
                        c = true;
                    }
                    if p.addr == addr {
                        p.addr_seen = Instant::now();
                    } else {
                        // One instance is heard on several networks. Keep the
                        // address already shown (the operator may have picked
                        // it) unless it has gone quiet, and never trade a
                        // routable address for loopback.
                        let p_loopback = p.addr.starts_with("127.");
                        let stale = p.addr_seen.elapsed() > Duration::from_secs(5);
                        if (p_loopback && !is_loopback) || (stale && (!is_loopback || p_loopback)) {
                            p.addr = addr;
                            p.addr_seen = Instant::now();
                            c = true;
                        }
                    }
                    c
                }
                None => {
                    st.sync.peers.push(Peer {
                        name,
                        addr,
                        version,
                        id,
                        last_seen: Instant::now(),
                        addr_seen: Instant::now(),
                    });
                    st.sync.peers.sort_by(|a, b| a.name.cmp(&b.name));
                    true
                }
            }
        };
        if changed {
            state::broadcast(&app);
        }
    }
}

fn reusable_udp(port: u16) -> std::io::Result<tokio::net::UdpSocket> {
    let sock = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    sock.set_reuse_port(true)?;
    sock.set_nonblocking(true)?;
    sock.bind(&std::net::SocketAddr::from(([0, 0, 0, 0], port)).into())?;
    tokio::net::UdpSocket::from_std(sock.into())
}

fn prune_peers(app: &AppHandle) {
    let changed = {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        let before = st.sync.peers.len();
        st.sync.peers.retain(|p| p.last_seen.elapsed() < PEER_TIMEOUT);
        st.sync.peers.len() != before
    };
    if changed {
        state::broadcast(app);
    }
}

// ---------------------------------------------------------------------------
// Playlist mirroring — the backup is a perfect copy of the main deck
// ---------------------------------------------------------------------------

/// Cheap content fingerprint: sha256 over (size, first 64 KiB, last 64 KiB).
/// Full-file hashing of multi-GB ProRes would take minutes; this reads at
/// most 128 KiB and distinguishes show media reliably.
async fn fingerprint(path: &str) -> std::io::Result<(u64, std::time::SystemTime, String)> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let meta = tokio::fs::metadata(path).await?;
    let (size, mtime) = (meta.len(), meta.modified()?);
    let mut f = tokio::fs::File::open(path).await?;
    let mut hasher = sha2::Sha256::new();
    hasher.update(size.to_le_bytes());
    let mut buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut buf).await?;
    hasher.update(&buf[..n]);
    if size > 128 * 1024 {
        f.seek(std::io::SeekFrom::End(-(64 * 1024))).await?;
        let n = f.read(&mut buf).await?;
        hasher.update(&buf[..n]);
    }
    let fp = hex::encode(&hasher.finalize()[..16]);
    Ok((size, mtime, fp))
}

mod hex {
    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

async fn fingerprint_cached(app: &AppHandle, path: &str) -> std::io::Result<String> {
    let meta = tokio::fs::metadata(path).await?;
    let (size, mtime) = (meta.len(), meta.modified()?);
    {
        let shared = app.state::<Shared>();
        let cache = shared.fp_cache.lock().unwrap();
        if let Some((s, m, fp)) = cache.get(path) {
            if *s == size && *m == mtime {
                return Ok(fp.clone());
            }
        }
    }
    let (size, mtime, fp) = fingerprint(path).await?;
    let shared = app.state::<Shared>();
    shared
        .fp_cache
        .lock()
        .unwrap()
        .insert(path.to_string(), (size, mtime, fp.clone()));
    Ok(fp)
}

/// Debounced worker: any playlist/clip-settings change (or a fresh link)
/// nudges it, and it brings the backup's media and layout in line.
fn start_mirror_worker(app: AppHandle) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    *app.state::<Shared>().mirror_tx.lock().unwrap() = Some(tx);
    tauri::async_runtime::spawn(async move {
        while rx.recv().await.is_some() {
            // Coalesce bursts (drag-adding ten files, probe results…).
            tokio::time::sleep(Duration::from_millis(500)).await;
            while rx.try_recv().is_ok() {}
            if let Err(e) = reconcile(&app).await {
                state::set_mirror_status(&app, &format!("mirror error: {e}"));
            }
        }
    });
}

pub fn trigger_mirror(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let tx = shared.mirror_tx.lock().unwrap();
    if let Some(tx) = &*tx {
        let _ = tx.send(());
    }
}

async fn reconcile(app: &AppHandle) -> Result<(), String> {
    let (linked, accepted, follower, clips) = {
        let shared = app.state::<Shared>();
        let st = shared.st();
        (
            st.sync.linked,
            st.sync.backup.as_ref().map(|b| b.accepted).unwrap_or(false),
            st.sync.follower.clone(),
            st.clips.clone(),
        )
    };
    let Some(addr) = follower else {
        state::set_mirror_status(app, "");
        return Ok(());
    };
    // Nothing is copied to a deck whose operator hasn't said yes.
    if !linked || !accepted {
        return Ok(());
    }

    state::set_mirror_status(app, "scanning…");
    let mut metas: Vec<(SyncClipMeta, String)> = Vec::new(); // (meta, source path)
    for c in &clips {
        if c.missing {
            continue;
        }
        let fp = fingerprint_cached(app, &c.path)
            .await
            .map_err(|e| format!("{}: {e}", c.name))?;
        let file = state::sanitize_filename(
            std::path::Path::new(&c.path)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| c.name.clone())
                .as_str(),
        );
        metas.push((
            SyncClipMeta {
                fp,
                file,
                looping: c.looping,
                in_ms: c.in_ms,
                out_ms: c.out_ms,
                gain: c.gain,
                duration_ms: c.duration_ms,
            },
            c.path.clone(),
        ));
    }

    let client = reqwest::Client::new();

    // What does the backup already have?
    let mut needed: Vec<&(SyncClipMeta, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for m in &metas {
        if !seen.insert(m.0.fp.clone()) {
            continue; // same file twice in the playlist
        }
        let url = format!("http://{addr}/sync/have/{}", m.0.fp);
        let have = client
            .get(&url)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .map_err(|e| format!("backup unreachable: {e}"))?
            .status()
            .is_success();
        if !have {
            needed.push(m);
        }
    }

    // Push missing media, with byte progress in the status line.
    let total = needed.len();
    for (i, (meta, path)) in needed.iter().enumerate() {
        let size = tokio::fs::metadata(path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let label = format!("uploading {}/{}: {}", i + 1, total, meta.file);
        state::set_mirror_status(app, &label);

        let file = tokio::fs::File::open(path)
            .await
            .map_err(|e| format!("{}: {e}", meta.file))?;
        let app2 = app.clone();
        let label2 = label.clone();
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let last_pct = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let stream = tokio_util::io::ReaderStream::new(file).inspect(move |chunk| {
            if let Ok(chunk) = chunk {
                use std::sync::atomic::Ordering;
                let s = sent.fetch_add(chunk.len() as u64, Ordering::Relaxed) + chunk.len() as u64;
                if size > 0 {
                    let pct = s * 100 / size;
                    if pct > last_pct.swap(pct, Ordering::Relaxed) && pct % 5 == 0 {
                        state::set_mirror_status(&app2, &format!("{label2} ({pct}%)"));
                    }
                }
            }
        });
        let url = format!(
            "http://{addr}/sync/media/{}?name={}",
            meta.fp,
            urlencode(&meta.file)
        );
        let res = client
            .post(&url)
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await
            .map_err(|e| format!("upload {}: {e}", meta.file))?;
        if !res.status().is_success() {
            return Err(format!("upload {}: HTTP {}", meta.file, res.status()));
        }
    }

    // Ship the layout over the sync socket.
    let payload = serde_json::json!({
        "type": "syncPlaylist",
        "payload": { "clips": metas.iter().map(|m| &m.0).collect::<Vec<_>>() }
    });
    {
        let shared = app.state::<Shared>();
        let tx = shared.sync_tx.lock().unwrap();
        match &*tx {
            Some(tx) => tx.send(payload.to_string()).map_err(|_| "link lost".to_string())?,
            None => return Ok(()), // unlinked mid-reconcile; next link retriggers
        }
    }
    state::set_mirror_status(app, "mirrored");
    Ok(())
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// What a backup deck's state broadcast says about the link, as the main
/// deck needs it.
fn read_backup_state(text: &str, own_name: &str) -> Option<BackupInfo> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let version = v.get("version")?.as_str()?.to_string();
    let sync = v.get("sync")?;
    let main = sync.get("main");
    let mut info = BackupInfo { version, ..Default::default() };
    match main {
        // Builds before 0.2 have no such field: they take the connection
        // but understand none of what this deck sends.
        None => {
            info.refused = Some(format!(
                "it runs version {}, which can't follow this deck. Install the same version on both",
                info.version
            ));
        }
        Some(m) if m.is_null() => {}
        Some(m) => {
            let theirs = m.get("name").and_then(|n| n.as_str()).unwrap_or("");
            if theirs == own_name {
                info.accepted = m.get("accepted").and_then(|a| a.as_bool()).unwrap_or(false);
            }
        }
    }
    info.offset_ms = sync.get("offsetMs").and_then(|o| o.as_f64());
    Some(info)
}

fn set_backup(app: &AppHandle, f: impl FnOnce(&mut state::AppState) -> bool) {
    let changed = {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        f(&mut st)
    };
    if changed {
        state::broadcast(app);
    }
}

/// (Re)connect to the selected backup deck. Called at startup and whenever
/// the operator picks a different follower (or None).
pub fn restart_follower(app: AppHandle) {
    let shared = app.state::<Shared>();
    if let Some(task) = shared.sync_task.lock().unwrap().take() {
        task.abort();
    }
    *shared.sync_tx.lock().unwrap() = None;

    let (target, version) = {
        let mut st = shared.st();
        st.sync.linked = false;
        st.sync.backup = None;
        (st.sync.follower.clone(), st.version.clone())
    };
    state::set_alert(&app, "backup-version", None);
    state::broadcast(&app);
    let Some(target) = target else { return };

    let app2 = app.clone();
    let own_name = deck_name();
    let task = tauri::async_runtime::spawn(async move {
        use tokio_tungstenite::tungstenite::{Error as WsError, Message};
        loop {
            let url = format!(
                "ws://{target}/ws?role=sync&name={}&v={}",
                urlencode(&own_name),
                urlencode(&version)
            );
            // Nagle off: a take must not sit in a send buffer waiting for
            // the previous packet's acknowledgement.
            let attempt = tokio::time::timeout(
                Duration::from_secs(3),
                tokio_tungstenite::connect_async_with_config(&url, None, true),
            )
            .await;
            match attempt {
                Ok(Ok((ws, _))) => {
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                    {
                        let shared = app2.state::<Shared>();
                        *shared.sync_tx.lock().unwrap() = Some(tx);
                        *shared.rtt_ms.lock().unwrap() = 0.0;
                        let mut st = shared.st();
                        st.sync.linked = true;
                        st.sync.backup = None;
                    }
                    crate::log::line("sync", &format!("linked to backup {target}"));
                    state::broadcast(&app2);

                    let (mut sink, mut stream) = ws.split();
                    let mut ping = tokio::time::interval(PING_INTERVAL);
                    let mut last_heard = Instant::now();
                    let mut was_accepted = false;
                    loop {
                        tokio::select! {
                            cmd = rx.recv() => match cmd {
                                Some(json) => {
                                    if sink.send(Message::Text(json)).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            },
                            _ = ping.tick() => {
                                if last_heard.elapsed() > LINK_TIMEOUT {
                                    crate::log::line("sync", "backup stopped answering; reconnecting");
                                    break;
                                }
                                let stamp = state::epoch_ms().to_be_bytes().to_vec();
                                if sink.send(Message::Ping(stamp)).await.is_err() {
                                    break;
                                }
                            }
                            incoming = stream.next() => match incoming {
                                Some(Ok(Message::Pong(p))) => {
                                    last_heard = Instant::now();
                                    if let Ok(b) = <[u8; 8]>::try_from(p.as_slice()) {
                                        let rtt = (state::epoch_ms() - f64::from_be_bytes(b)).clamp(0.0, 2000.0);
                                        let shared = app2.state::<Shared>();
                                        let mut cur = shared.rtt_ms.lock().unwrap();
                                        // Queueing only ever adds delay, so
                                        // low readings are the truthful ones:
                                        // take them at once, drift up slowly.
                                        *cur = if *cur == 0.0 || rtt < *cur { rtt } else { *cur + 0.1 * (rtt - *cur) };
                                    }
                                }
                                // The backup pushes its state; read what it
                                // says about this link.
                                Some(Ok(Message::Text(text))) => {
                                    last_heard = Instant::now();
                                    if let Some(info) = read_backup_state(&text, &own_name) {
                                        let newly = info.accepted && !was_accepted;
                                        was_accepted = info.accepted;
                                        let mismatch = (info.version != version && info.refused.is_none()).then(|| (
                                            "warn",
                                            format!(
                                                "The backup deck runs version {} and this deck runs {version}. Put the same version on both: decks on different versions can miss each other's commands.",
                                                info.version
                                            ),
                                        ));
                                        state::set_alert(&app2, "backup-version", mismatch);
                                        set_backup(&app2, |st| {
                                            let same = st.sync.backup.as_ref().map(|b| {
                                                b.accepted == info.accepted
                                                    && b.version == info.version
                                                    && b.refused == info.refused
                                                    && b.offset_ms == info.offset_ms
                                            }).unwrap_or(false);
                                            st.sync.backup = Some(info);
                                            !same
                                        });
                                        if newly {
                                            // Accepted: bring its playlist and
                                            // media in line.
                                            trigger_mirror(&app2);
                                        }
                                    }
                                }
                                Some(Ok(_)) => { last_heard = Instant::now(); }
                                _ => break,
                            },
                        }
                    }

                    {
                        let shared = app2.state::<Shared>();
                        *shared.sync_tx.lock().unwrap() = None;
                        let mut st = shared.st();
                        st.sync.linked = false;
                        if let Some(b) = st.sync.backup.as_mut() {
                            b.accepted = false;
                            b.offset_ms = None;
                        }
                    }
                    crate::log::line("sync", "link to backup lost");
                    state::broadcast(&app2);
                }
                // The backup answered and said no (busy, or its operator
                // declined): say why instead of silently retrying.
                Ok(Err(WsError::Http(resp))) => {
                    let why = resp
                        .headers()
                        .get("x-avplayback-refused")
                        .and_then(|h| h.to_str().ok())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("it answered HTTP {}", resp.status()));
                    set_backup(&app2, |st| {
                        let same = st.sync.backup.as_ref().and_then(|b| b.refused.as_deref()) == Some(why.as_str());
                        st.sync.backup = Some(BackupInfo { refused: Some(why), ..Default::default() });
                        !same
                    });
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    *shared.sync_task.lock().unwrap() = Some(task);
}
