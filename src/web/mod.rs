//! 内嵌单二进制 WebUI 服务（`bdmenu-snap --web`）。
//! 支持 Windows 与 Linux 无头 VPS / NAS / Docker，零外部前端运行依赖。

pub mod auth;
pub mod fs_browse;
pub mod session;

use crate::config::CaptureMode;
use crate::web::auth::{extract_session_token, SESSION_COOKIE};
use crate::web::session::{
    HdmvExportReq, HdrUpdateReq, ImageHostUpdateReq, PlayerCmdReq, WebAppState,
    WebSettingsUpdateReq,
};
use axum::extract::{Path as AxPath, Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const INDEX_HTML: &str = include_str!("../../web/index.html");
const APP_CSS: &str = include_str!("../../web/app.css");
const APP_JS: &str = include_str!("../../web/app.js");
const ICON_PNG: &[u8] = include_bytes!("../../assets/icon_64.png");

#[derive(Debug, Clone)]
pub struct WebServerConfig {
    pub listen: String,
    pub roots: Vec<PathBuf>,
    pub password: Option<String>,
    pub shots_dir: Option<PathBuf>,
    pub region: Option<String>,
}

pub fn parse_web_args(args: &[String]) -> WebServerConfig {
    let mut listen_opt: Option<String> = std::env::var("BDMS_LISTEN").ok().filter(|s| !s.trim().is_empty());
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(env_roots) = std::env::var("BDMS_ROOTS") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for part in env_roots.split(sep) {
            let t = part.trim();
            if !t.is_empty() {
                roots.push(PathBuf::from(t));
            }
        }
    }
    let mut password: Option<String> = std::env::var("BDMS_PASSWORD")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut shots_dir: Option<PathBuf> = std::env::var("BDMS_SHOTS_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let mut region: Option<String> = std::env::var("BDMS_REGION")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--listen" | "-l" => {
                if let Some(v) = args.get(i + 1) {
                    listen_opt = Some(v.clone());
                    i += 1;
                }
            }
            "--port" | "-p" => {
                if let Some(v) = args.get(i + 1) {
                    let host = if password.is_some() { "0.0.0.0" } else { "127.0.0.1" };
                    listen_opt = Some(format!("{host}:{v}"));
                    i += 1;
                }
            }
            "--root" | "-r" => {
                if let Some(v) = args.get(i + 1) {
                    roots.push(PathBuf::from(v));
                    i += 1;
                }
            }
            "--password" => {
                if let Some(v) = args.get(i + 1) {
                    password = Some(v.clone());
                    i += 1;
                }
            }
            "--shots-dir" => {
                if let Some(v) = args.get(i + 1) {
                    shots_dir = Some(PathBuf::from(v));
                    i += 1;
                }
            }
            "--region" => {
                if let Some(v) = args.get(i + 1) {
                    region = Some(v.clone());
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    // 安全默认值：未设密码时默认仅绑定本机回环，设置密码后默认 0.0.0.0:8787
    let listen = listen_opt.unwrap_or_else(|| {
        if password.is_some() {
            "0.0.0.0:8787".to_string()
        } else {
            "127.0.0.1:8787".to_string()
        }
    });

    WebServerConfig {
        listen,
        roots,
        password,
        shots_dir,
        region,
    }
}

pub fn run_web_server(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = parse_web_args(args);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move { serve_async(cfg).await })
}

async fn serve_async(cfg: WebServerConfig) -> Result<(), Box<dyn std::error::Error>> {
    let state = WebAppState::create(cfg.roots, cfg.password, cfg.shots_dir, cfg.region);
    let app = build_router(Arc::clone(&state));

    let listener = tokio::net::TcpListener::bind(&cfg.listen).await?;
    let local_addr = listener.local_addr()?;
    println!("============================================================");
    println!(" BDMenuSnap WebUI v{}", env!("CARGO_PKG_VERSION"));
    println!(" Listen   : http://{local_addr}");
    println!(
        " Auth     : {}",
        if state.auth.is_enabled() {
            "Password Protected (Cookie Session)"
        } else {
            "Disabled (Localhost / Reverse Proxy mode)"
        }
    );
    println!(" Roots    :");
    for r in state.sandbox.roots_info() {
        println!("   - {} ({})", r.name, r.path);
    }
    println!(" ShotsDir : {}", state.shots_root.display());
    println!("============================================================");

    let shutdown_state = Arc::clone(&state);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            println!("\nShutting down BDMenuSnap WebUI...");
            shutdown_state.shutdown();
        })
        .await?;
    Ok(())
}

pub fn build_router(state: Arc<WebAppState>) -> Router {
    let protected = Router::new()
        .route("/api/fs/roots", get(api_fs_roots))
        .route("/api/fs/list", get(api_fs_list))
        .route("/api/state", get(api_state))
        .route("/api/frame.jpg", get(api_frame_jpeg))
        .route("/api/disc/open", post(api_disc_open))
        .route("/api/disc/select", post(api_disc_select))
        .route("/api/disc/close", post(api_disc_close))
        .route("/api/player/cmd", post(api_player_cmd))
        .route("/api/player/mouse", post(api_player_mouse))
        .route("/api/hdr", post(api_hdr_update))
        .route("/api/image-host", get(api_image_host_get).post(api_image_host_update))
        .route("/api/settings", get(api_settings_get).post(api_settings_update))
        .route("/api/slowpics/verify", post(api_slowpics_verify))
        .route("/api/capture", post(api_capture))
        .route("/api/shots", get(api_shots_list))
        .route("/api/shots/upload", post(api_shot_upload))
        .route("/api/shots/upload-batch", post(api_shots_upload_batch))
        .route("/api/shots/*rel", get(api_shot_get).delete(api_shot_delete))
        .route("/api/bdinfo", get(api_bdinfo))
        .route("/api/hdmv/export", post(api_hdmv_export))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            require_auth_mw,
        ));

    Router::new()
        .route("/", get(serve_index))
        .route("/assets/app.css", get(serve_css))
        .route("/assets/app.js", get(serve_js))
        .route("/assets/icon.png", get(serve_icon))
        .route("/api/health", get(api_health))
        .route("/api/auth/status", get(api_auth_status))
        .route("/api/auth/login", post(api_auth_login))
        .route("/api/auth/logout", post(api_auth_logout))
        .merge(protected)
        .with_state(state)
}

async fn require_auth_mw(
    State(state): State<Arc<WebAppState>>,
    req: Request,
    next: Next,
) -> Response {
    if state.auth.is_authorized(req.headers()) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "需要登录验证" })),
        )
            .into_response()
    }
}

async fn serve_index() -> impl IntoResponse {
    (
        [(CACHE_CONTROL, "no-cache")],
        Html(INDEX_HTML),
    )
}

async fn serve_css() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/css; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        APP_CSS,
    )
}

async fn serve_js() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        APP_JS,
    )
}

async fn serve_icon() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "image/png"),
            (CACHE_CONTROL, "public, max-age=86400"),
        ],
        ICON_PNG,
    )
}

async fn api_health() -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

#[derive(Serialize)]
struct AuthStatusResp {
    enabled: bool,
    authenticated: bool,
}

async fn api_auth_status(
    State(state): State<Arc<WebAppState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    Json(AuthStatusResp {
        enabled: state.auth.is_enabled(),
        authenticated: state.auth.is_authorized(&headers),
    })
}

#[derive(Deserialize)]
struct LoginReq {
    password: String,
}

async fn api_auth_login(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<LoginReq>,
) -> Response {
    if !state.auth.verify_password(&req.password) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "密码错误" })),
        )
            .into_response();
    }
    let tok = state.auth.create_session();
    let cookie = format!("{SESSION_COOKIE}={tok}; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800");
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(SET_COOKIE, hv);
    }
    resp
}

async fn api_auth_logout(
    State(state): State<Arc<WebAppState>>,
    headers: HeaderMap,
) -> Response {
    if let Some(tok) = extract_session_token(&headers) {
        state.auth.revoke_session(&tok);
    }
    let cookie = format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(SET_COOKIE, hv);
    }
    resp
}

async fn api_fs_roots(State(state): State<Arc<WebAppState>>) -> impl IntoResponse {
    Json(state.sandbox.roots_info())
}

#[derive(Deserialize)]
struct BrowseQuery {
    path: Option<String>,
    q: Option<String>,
}

async fn api_fs_list(
    State(state): State<Arc<WebAppState>>,
    Query(q): Query<BrowseQuery>,
) -> Response {
    match state.sandbox.browse(q.path.as_deref(), q.q.as_deref()) {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn api_state(State(state): State<Arc<WebAppState>>) -> impl IntoResponse {
    state.touch_viewer();
    Json(state.get_state())
}

#[derive(Deserialize)]
struct FrameQuery {
    #[serde(default)]
    after: u64,
}

/// 低延迟智能长轮询帧接口：新帧到达立即返回 JPEG；静止无变化超时返回 204 节省带宽。
async fn api_frame_jpeg(
    State(state): State<Arc<WebAppState>>,
    Query(q): Query<FrameQuery>,
) -> Response {
    state.touch_viewer();

    let read_if_newer = |min_seq: u64| -> Option<(u64, Vec<u8>)> {
        let lf = state.latest_frame.lock().ok()?;
        if !lf.jpeg.is_empty() && lf.seq > min_seq {
            Some((lf.seq, lf.jpeg.clone()))
        } else {
            None
        }
    };

    let frame = if let Some(hit) = read_if_newer(q.after) {
        Some(hit)
    } else {
        let notified = state.frame_notify.notified();
        let _ = tokio::time::timeout(Duration::from_millis(350), notified).await;
        read_if_newer(q.after)
    };

    match frame {
        Some((seq, jpeg)) => {
            let mut resp = jpeg.into_response();
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            resp.headers_mut().insert(
                CACHE_CONTROL,
                HeaderValue::from_static("no-store, no-cache, must-revalidate"),
            );
            if let Ok(hv) = HeaderValue::from_str(&seq.to_string()) {
                resp.headers_mut().insert("x-frame-seq", hv);
            }
            resp
        }
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

#[derive(Deserialize)]
struct OpenDiscReq {
    path: String,
}

async fn api_disc_open(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<OpenDiscReq>,
) -> Response {
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || st.open_disc_path(&req.path)).await {
        Ok(Ok(dto)) => Json(dto).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct SelectDiscReq {
    index: usize,
}

async fn api_disc_select(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<SelectDiscReq>,
) -> Response {
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || {
        st.activate_disc(req.index)?;
        Ok::<_, String>(st.get_state())
    })
    .await
    {
        Ok(Ok(dto)) => Json(dto).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn api_disc_close(State(state): State<Arc<WebAppState>>) -> impl IntoResponse {
    state.close_disc();
    Json(state.get_state())
}

async fn api_player_cmd(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<PlayerCmdReq>,
) -> Response {
    match state.handle_player_cmd(req) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
struct MouseReq {
    action: String,
    x: f32,
    y: f32,
}

async fn api_player_mouse(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<MouseReq>,
) -> impl IntoResponse {
    let st = Arc::clone(&state);
    let _ = tokio::task::spawn_blocking(move || st.handle_mouse(&req.action, req.x, req.y)).await;
    Json(serde_json::json!({ "ok": true }))
}

async fn api_hdr_update(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<HdrUpdateReq>,
) -> Response {
    match state.update_hdr(req) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn api_image_host_get(State(state): State<Arc<WebAppState>>) -> impl IntoResponse {
    Json(state.get_image_host_dto())
}

async fn api_image_host_update(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ImageHostUpdateReq>,
) -> Response {
    match state.update_image_host(req) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn api_settings_get(State(state): State<Arc<WebAppState>>) -> Response {
    match state.get_settings_dto() {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn api_settings_update(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<WebSettingsUpdateReq>,
) -> Response {
    match state.update_settings(req) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
struct SlowPicsVerifyReq {
    cookie: Option<String>,
    proxy: Option<String>,
}

async fn api_slowpics_verify(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<SlowPicsVerifyReq>,
) -> Response {
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || st.verify_slowpics_cookie(req.cookie, req.proxy)).await
    {
        Ok(Ok(logged_in)) => Json(serde_json::json!({ "ok": true, "logged_in": logged_in })).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct ShotUploadReq {
    rel_path: String,
    #[serde(default)]
    force: bool,
}

async fn api_shot_upload(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ShotUploadReq>,
) -> Response {
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || st.upload_shot(&req.rel_path, req.force)).await {
        Ok(Ok(u)) => Json(u).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct ShotUploadBatchReq {
    rel_paths: Vec<String>,
}

async fn api_shots_upload_batch(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ShotUploadBatchReq>,
) -> Response {
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || st.upload_shots_batch(req.rel_paths)).await {
        Ok(Ok(res)) => Json(res).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct CaptureReq {
    #[serde(default)]
    mode: Option<String>,
}

async fn api_capture(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<CaptureReq>,
) -> Response {
    let mode = match req.mode.as_deref().unwrap_or("smart") {
        "composite" => CaptureMode::Composite,
        "native" => CaptureMode::NativeVideo,
        _ => CaptureMode::Smart,
    };
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || st.take_capture(mode)).await {
        Ok(Ok(item)) => Json(item).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn api_shots_list(State(state): State<Arc<WebAppState>>) -> impl IntoResponse {
    let st = Arc::clone(&state);
    let list = tokio::task::spawn_blocking(move || st.list_shots())
        .await
        .unwrap_or_default();
    Json(list)
}

#[derive(Deserialize)]
struct ShotGetQuery {
    #[serde(default)]
    download: Option<String>,
}

async fn api_shot_get(
    State(state): State<Arc<WebAppState>>,
    AxPath(rel): AxPath<String>,
    Query(q): Query<ShotGetQuery>,
) -> Response {
    let rel_clean = rel.trim_start_matches('/').to_string();
    let Ok(path) = state.resolve_shot_file(&rel_clean) else {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    };
    let read_path = path.clone();
    let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || std::fs::read(&read_path)).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Read Error").into_response();
    };
    let mut resp = bytes.into_response();
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("image/png"));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=60"));
    let want_dl = q
        .download
        .as_deref()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    if want_dl {
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shot.png")
            .replace('"', "");
        if let Ok(hv) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
            resp.headers_mut().insert(CONTENT_DISPOSITION, hv);
        }
    }
    resp
}

async fn api_shot_delete(
    State(state): State<Arc<WebAppState>>,
    AxPath(rel): AxPath<String>,
) -> Response {
    let rel_clean = rel.trim_start_matches('/').to_string();
    match state.delete_shot(&rel_clean) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn api_bdinfo(State(state): State<Arc<WebAppState>>) -> Response {
    let st = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || st.get_bdinfo()).await {
        Ok(Ok(rep)) => Json(rep).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn api_hdmv_export(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<HdmvExportReq>,
) -> Response {
    match state.start_hdmv_export(req) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}
