use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Path, Query, Request, State,
    },
    http::{header, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::state::{self, Shared, Source};

/// The web remote serves the same built frontend bundle the native windows
/// use; the app decides between control/output views from the URL path.
#[derive(RustEmbed)]
#[folder = "../desktop-ui/dist/"]
struct Assets;

/// User guide, served at /help. The remote-access URLs in the document use
/// this placeholder address; it is swapped for the live server address at
/// request time so the copy buttons yield working URLs.
const HELP_HTML: &str = include_str!("../../docs/AVPlayback_UserGuide.html");
const HELP_ADDR_PLACEHOLDER: &str = "10.1.10.140:3100";

/// A main deck that declares a version pings once a second; one that has
/// gone this long without a word is gone (a pulled cable closes nothing).
const MAIN_SILENCE: Duration = Duration::from_secs(6);

/// (Re)start the web server using the network settings currently in state.
/// Any previous server task is aborted first.
pub fn restart(app: AppHandle) {
    let shared = app.state::<Shared>();
    for handle in shared.server.lock().unwrap().drain(..) {
        handle.abort();
    }

    let (ip, port) = {
        let st = shared.st();
        (st.network.bind_ip(), st.network.port)
    };
    // The app's own windows always talk to 127.0.0.1, whichever network
    // port the server is tied to: a page loaded from the app may not fetch
    // media from another address on Windows.
    let mut addrs = vec![SocketAddr::new(ip, port)];
    if !ip.is_unspecified() && !ip.is_loopback() {
        addrs.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }

    let mut tasks = Vec::new();
    for (n, addr) in addrs.into_iter().enumerate() {
        let app2 = app.clone();
        tasks.push(tauri::async_runtime::spawn(async move {
            // Give the previous listener a moment to release the port.
            tokio::time::sleep(Duration::from_millis(150)).await;
            let listener = match tokio::net::TcpListener::bind(addr).await {
                Ok(l) => {
                    if n == 0 {
                        set_error(&app2, None);
                    }
                    l
                }
                Err(e) => {
                    crate::log::line("server", &format!("could not listen on {addr}: {e}"));
                    if n == 0 {
                        set_error(
                            &app2,
                            Some(format!(
                                "Port {} is in use by another program, so web remotes, the web output and Backup Sync are off ({e}). Pick another port in Advanced Settings, or close the other program and press Apply.",
                                addr.port()
                            )),
                        );
                    }
                    return;
                }
            };

            let router = Router::new()
                .route("/ws", get(ws_handler))
                .route("/media/:id", get(media_handler))
                .route("/sync/have/:fp", get(sync_have_handler))
                .route(
                    "/sync/media/:fp",
                    axum::routing::post(sync_upload_handler)
                        .layer(axum::extract::DefaultBodyLimit::disable()),
                )
                .route("/help", get(help_handler))
                .route("/format-samples/:name", get(sample_handler))
                .route("/streamdeck-plugin", get(streamdeck_handler))
                .fallback(static_handler)
                .with_state(app2.clone());

            // Nagle off: commands are a few bytes each and must leave now,
            // not when the previous packet has been acknowledged.
            let served = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .tcp_nodelay(true)
            .await;
            if let Err(e) = served {
                set_error(&app2, Some(format!("The web server stopped: {e}")));
            }
        }));
    }
    *shared.server.lock().unwrap() = tasks;
}

fn set_error(app: &AppHandle, error: Option<String>) {
    {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        st.network.error = error.clone();
    }
    // Also where the operator is looking, not only inside Advanced Settings.
    state::set_alert(app, "server", error.map(|e| ("error", e)));
    state::broadcast(app);
}

// ---------------------------------------------------------------------------
// Media streaming
// ---------------------------------------------------------------------------

/// Stream a playlisted file with range-request support (ServeFile handles
/// the Range headers video elements send when seeking). Only files that are
/// actually in the playlist are reachable — the id is the only key.
async fn media_handler(
    Path(id): Path<String>,
    State(app): State<AppHandle>,
    req: Request,
) -> impl IntoResponse {
    let path = {
        let shared = app.state::<Shared>();
        let st = shared.st();
        st.clips.iter().find(|c| c.id == id).map(|c| c.path.clone())
    };
    match path {
        Some(path) => {
            let mime = media_mime(&path);
            match ServeFile::new(path).oneshot(req).await {
                Ok(res) => {
                    let mut res = res.into_response();
                    if let (Some(mime), true) = (mime, res.status().is_success()) {
                        if let Ok(v) = header::HeaderValue::from_str(&mime) {
                            res.headers_mut().insert(header::CONTENT_TYPE, v);
                        }
                    }
                    res
                }
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        None => (StatusCode::NOT_FOUND, "no such clip").into_response(),
    }
}

/// Content types the general-purpose guess gets wrong for video: a media
/// engine can refuse a file it could play because of the label on it.
fn media_mime(path: &str) -> Option<String> {
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())?;
    let mime = match ext.as_str() {
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "mxf" => "application/mxf",
        "m4v" => "video/mp4",
        "m4a" => "audio/mp4",
        "mkv" => "video/x-matroska",
        _ => return None,
    };
    Some(mime.to_string())
}

// ---------------------------------------------------------------------------
// Format samples — tiny files the control window plays to learn, for real,
// what this machine's media engine can play (see tools/make-format-samples.sh)
// ---------------------------------------------------------------------------

#[derive(RustEmbed)]
#[folder = "format-samples/"]
struct FormatSamples;

/// Serve a built-in sample the way real media is served: same content
/// types, and with the byte ranges media engines insist on.
async fn sample_handler(Path(name): Path<String>, headers: axum::http::HeaderMap) -> Response {
    let Some(file) = FormatSamples::get(&name) else {
        return (StatusCode::NOT_FOUND, "no such sample").into_response();
    };
    let data = file.data;
    let total = data.len();
    let mime = media_mime(&name)
        .unwrap_or_else(|| mime_guess::from_path(&name).first_or_octet_stream().to_string());
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| {
            let (a, b) = v.split_once('-')?;
            if a.is_empty() {
                // "-500": the last 500 bytes.
                let n = b.parse::<usize>().ok()?.min(total);
                (n > 0).then(|| (total - n, total - 1))
            } else {
                let a = a.parse::<usize>().ok()?;
                let b = if b.is_empty() { total - 1 } else { b.parse::<usize>().ok()?.min(total - 1) };
                (a <= b && a < total).then_some((a, b))
            }
        });
    match range {
        Some((a, b)) => (
            StatusCode::PARTIAL_CONTENT,
            [
                (header::CONTENT_TYPE, mime),
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_RANGE, format!("bytes {a}-{b}/{total}")),
            ],
            data[a..=b].to_vec(),
        )
            .into_response(),
        None => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime), (header::ACCEPT_RANGES, "bytes".to_string())],
            data.into_owned(),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Playlist mirroring — receiving side
// ---------------------------------------------------------------------------

fn valid_fp(fp: &str) -> bool {
    (16..=64).contains(&fp.len()) && fp.chars().all(|c| c.is_ascii_hexdigit())
}

/// Media may only be pushed here by the main deck this deck's operator
/// accepted.
fn from_accepted_main(app: &AppHandle, remote: &SocketAddr) -> bool {
    let shared = app.state::<Shared>();
    let st = shared.st();
    st.sync
        .main
        .as_ref()
        .map(|m| {
            m.accepted
                && m.addr
                    .parse::<SocketAddr>()
                    .map(|a| a.ip() == remote.ip())
                    .unwrap_or(false)
        })
        .unwrap_or(false)
}

/// Does this deck's sync-media cache already hold content `fp`?
async fn sync_have_handler(
    Path(fp): Path<String>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    State(app): State<AppHandle>,
) -> impl IntoResponse {
    if !from_accepted_main(&app, &remote) {
        return StatusCode::FORBIDDEN;
    }
    if !valid_fp(&fp) {
        return StatusCode::BAD_REQUEST;
    }
    let Some(dir) = state::sync_media_dir(&app) else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    let prefix = format!("{fp}_");
    let found = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        })
        .unwrap_or(false);
    if found {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

/// Receive one media file from a main deck, streamed straight to the
/// sync-media cache (temp file + rename, so a dropped transfer never
/// leaves a half-written clip behind).
async fn sync_upload_handler(
    Path(fp): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    State(app): State<AppHandle>,
    req: Request,
) -> impl IntoResponse {
    if !from_accepted_main(&app, &remote) {
        return (StatusCode::FORBIDDEN, "this deck has not accepted a main deck");
    }
    if !valid_fp(&fp) {
        return (StatusCode::BAD_REQUEST, "bad fingerprint");
    }
    let name = state::sanitize_filename(params.get("name").map(String::as_str).unwrap_or("clip"));
    let Some(dir) = state::sync_media_dir(&app) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "no cache dir");
    };
    let final_path = dir.join(format!("{fp}_{name}"));
    let tmp_path = dir.join(format!(".{fp}.part"));

    use tokio::io::AsyncWriteExt;
    let mut file = match tokio::fs::File::create(&tmp_path).await {
        Ok(f) => f,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "cannot write cache"),
    };
    let mut stream = req.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return (StatusCode::INTERNAL_SERVER_ERROR, "transfer interrupted");
        };
        if file.write_all(&chunk).await.is_err() {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return (StatusCode::INTERNAL_SERVER_ERROR, "disk write failed");
        }
    }
    if file.flush().await.is_err()
        || tokio::fs::rename(&tmp_path, &final_path).await.is_err()
    {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return (StatusCode::INTERNAL_SERVER_ERROR, "finalize failed");
    }
    (StatusCode::OK, "stored")
}

// ---------------------------------------------------------------------------
// Static files
// ---------------------------------------------------------------------------

async fn static_handler(uri: Uri) -> impl IntoResponse {
    let path = uri.path().trim_start_matches('/');
    let lower = path.to_ascii_lowercase();

    // App routes (case-insensitive) fall through to the SPA entry point.
    let file = if path.is_empty() || lower == "control" || lower == "output" {
        "index.html".to_string()
    } else {
        path.to_string()
    };

    match Assets::get(&file).or_else(|| Assets::get("index.html")) {
        Some(content) => {
            let mime = mime_guess::from_path(&file).first_or_octet_stream();
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, mime.as_ref().to_string())],
                content.data.into_owned(),
            )
                .into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            "frontend bundle not built — run `pnpm --dir desktop-ui build`",
        )
            .into_response(),
    }
}

/// The Stream Deck plugin, built by `streamdeck/build.sh`. The app carries it
/// so the guide can hand it over: no store, no repository to find.
const STREAMDECK_PLUGIN: &[u8] =
    include_bytes!("../../streamdeck/com.avplayback.streamdeck.streamDeckPlugin");

async fn streamdeck_handler() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"com.avplayback.streamdeck.streamDeckPlugin\"",
            ),
        ],
        STREAMDECK_PLUGIN,
    )
}

async fn help_handler(State(app): State<AppHandle>) -> impl IntoResponse {
    let addr = {
        let shared = app.state::<Shared>();
        let st = shared.st();
        format!("{}:{}", st.network.ip, st.network.port)
    };
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        HELP_HTML.replace(HELP_ADDR_PLACEHOLDER, &addr),
    )
}

// ---------------------------------------------------------------------------
// WebSocket sync
// ---------------------------------------------------------------------------

/// What a websocket is: a browser remote, or a main deck driving this one.
#[derive(Clone)]
enum Role {
    Remote,
    Main { conn: u64, pings: bool },
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(params): Query<HashMap<String, String>>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    State(app): State<AppHandle>,
) -> impl IntoResponse {
    // A main deck connects with ?role=sync. It is let in, shown to this
    // deck's operator, and its commands only take effect once accepted.
    let role = if params.get("role").map(|r| r == "sync").unwrap_or(false) {
        let name = params
            .get("name")
            .cloned()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| remote.ip().to_string());
        let declared = params.get("v").cloned();
        let version = declared.clone().unwrap_or_else(|| "0.1 (older)".into());
        match state::main_connected(&app, name, remote.to_string(), version) {
            Ok(conn) => Role::Main { conn, pings: declared.is_some() },
            Err(why) => {
                let ascii: String = why.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).collect();
                let mut res = (StatusCode::CONFLICT, why).into_response();
                if let Ok(v) = HeaderValue::from_str(&ascii) {
                    res.headers_mut().insert("x-avplayback-refused", v);
                }
                return res;
            }
        }
    } else {
        Role::Remote
    };
    ws.on_upgrade(move |socket| handle_socket(socket, app, role))
}

async fn handle_socket(socket: WebSocket, app: AppHandle, role: Role) {
    let shared = app.state::<Shared>();
    let mut rx = shared.tx.subscribe();
    let mut kick = shared.sync_in_kick.subscribe();
    let (mut sender, mut receiver) = socket.split();
    let main_conn = match &role {
        Role::Main { conn, .. } => Some(*conn),
        Role::Remote => None,
    };
    let watch_silence = matches!(role, Role::Main { pings: true, .. });

    // Full state on connect, then push every broadcast.
    let initial = state::state_json(&app).to_string();
    if sender.send(Message::Text(initial)).await.is_ok() {
        let mut idle = tokio::time::interval(Duration::from_secs(2));
        let mut last_heard = std::time::Instant::now();
        loop {
            tokio::select! {
                update = rx.recv() => {
                    match update {
                        Ok(json) => {
                            if sender.send(Message::Text(json)).await.is_err() {
                                break;
                            }
                        }
                        // Lagged: skip to the most recent state.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
                // This deck's operator declined the main deck.
                _ = kick.changed(), if main_conn.is_some() => break,
                _ = idle.tick(), if watch_silence => {
                    if last_heard.elapsed() > MAIN_SILENCE {
                        crate::log::line("sync", "main deck went silent; dropping its connection");
                        break;
                    }
                }
                incoming = receiver.next() => {
                    last_heard = std::time::Instant::now();
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<state::Command>(&text) {
                                Ok(mut cmd) => {
                                    let source = match main_conn {
                                        Some(conn) => {
                                            // Nothing a main deck sends counts
                                            // until this deck's operator has
                                            // accepted it.
                                            let ok = app.state::<Shared>().st().sync.main.as_ref()
                                                .map(|m| m.conn == conn && m.accepted)
                                                .unwrap_or(false);
                                            if !ok {
                                                continue;
                                            }
                                            Source::Sync
                                        }
                                        None => Source::Remote,
                                    };
                                    // Stamp the playhead with its arrival
                                    // time before it waits in any queue.
                                    if let state::Command::SyncClock { recv_epoch_ms, .. } = &mut cmd {
                                        *recv_epoch_ms = state::epoch_ms();
                                    }
                                    // One queue for every source keeps
                                    // commands in the order they arrived.
                                    state::submit(&app, cmd, source);
                                }
                                Err(e) => {
                                    let head: String = text.chars().take(120).collect();
                                    crate::log::line("server", &format!("ignored a command this version doesn't know: {head} ({e})"));
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Err(_)) => break,
                        _ => {}
                    }
                }
            }
        }
    }
    if let Some(conn) = main_conn {
        state::main_disconnected(&app, conn);
    }
}
