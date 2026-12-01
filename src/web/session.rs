//! WebUI 服务端核心会话状态：统一协调无头播放、按需 JPEG 推流、无损截图、BDInfo 与 HDMV 导出。

use crate::bdinfo::{scan_bdmv, BdInfoReport};
use crate::config::{
    load_config, save_config, AppConfig, CaptureMode, HdrOutputMode, HdrToneMapAlgo, HwDecodeMode,
    ImageHostProvider, ImageLinkFormat,
};
use crate::disc::{
    format_bytes, resolve_disc_collection, sanitize_filename, DiscCollection, DiscInfo, DiscKind,
};
use crate::hdmv::{export_hdmv_menus_with_opts, ffmpeg_has_libplacebo, ExportOptions};
#[cfg(not(windows))]
use crate::hdr_tonemap::{tonemap_rgba8_inplace, HdrSignalKind};
use crate::hdr_tonemap::HdrToneMapParams;
use crate::headless_host::HeadlessHost;
use crate::image_host::{self, ImageHostConfig, UploadedImage};
use crate::vlc::{
    EngineOptions, PlaybackSnapshot, VlcCmd, VlcEvent, VlcWorker, NAV_ACTIVATE, NAV_DOWN,
    NAV_LEFT, NAV_POPUP, NAV_RIGHT, NAV_UP,
};
use crate::web::auth::AuthManager;
use crate::web::fs_browse::RootSandbox;
use chrono::{DateTime, Local};
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, RgbaImage};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

#[derive(Debug, Clone, Default)]
pub struct LatestFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ExportStatusDto {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub message: String,
    pub error: Option<String>,
    pub exported_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShotItemDto {
    pub name: String,
    pub rel_path: String,
    pub width: u32,
    pub height: u32,
    pub file_bytes: u64,
    pub size_label: String,
    pub time_label: String,
    pub is_hdmv_export: bool,
    pub uploaded: Option<UploadedImage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageHostDto {
    pub provider: ImageHostProvider,
    pub endpoint: String,
    pub api_key_set: bool,
    pub field_name: String,
    pub custom_header: String,
    pub json_path: String,
    pub proxy: String,
    pub link_format: ImageLinkFormat,
    pub auto_upload: bool,
    pub slowpics_cookie_set: bool,
    pub slowpics_browser_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ImageHostUpdateReq {
    pub provider: Option<ImageHostProvider>,
    pub endpoint: Option<String>,
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    pub field_name: Option<String>,
    pub custom_header: Option<String>,
    pub json_path: Option<String>,
    pub proxy: Option<String>,
    pub link_format: Option<ImageLinkFormat>,
    pub auto_upload: Option<bool>,
    pub slowpics_cookie: Option<String>,
    #[serde(default)]
    pub clear_slowpics_cookie: bool,
    pub slowpics_browser_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebSettingsDto {
    pub capture_mode: CaptureMode,
    pub png_optipng_enabled: bool,
    pub png_optipng_level: u8,
    pub optipng_version: Option<String>,
    pub shots_dir: String,
    pub bluray_region: String,
    pub auto_match_region: bool,
    pub auto_skip_intro: bool,
    pub menu_language: String,
    pub disc_caching_ms: u32,
    pub hdr: HdrStateDto,
    pub image_host: ImageHostDto,
}

#[derive(Debug, Deserialize)]
pub struct WebSettingsUpdateReq {
    pub capture_mode: Option<CaptureMode>,
    pub png_optipng_enabled: Option<bool>,
    pub png_optipng_level: Option<u8>,
    pub bluray_region: Option<String>,
    pub auto_match_region: Option<bool>,
    pub auto_skip_intro: Option<bool>,
    pub menu_language: Option<String>,
    pub disc_caching_ms: Option<u32>,
    pub hdr: Option<HdrUpdateReq>,
    pub image_host: Option<ImageHostUpdateReq>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadBatchItemDto {
    pub rel_path: String,
    pub ok: bool,
    pub uploaded: Option<UploadedImage>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadBatchResultDto {
    pub ok_count: usize,
    pub err_count: usize,
    pub joined_text: String,
    pub items: Vec<UploadBatchItemDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscSummaryDto {
    pub index: usize,
    pub name: String,
    pub short_label: String,
    pub badge: String,
    pub is_uhd: bool,
    pub root_path: String,
    pub has_bdmv: bool,
    pub video_codec: String,
    pub main_duration_secs: u64,
    pub total_size_label: String,
    pub region_label: Option<String>,
    pub igs_clips: Vec<IgsClipDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IgsClipDto {
    pub clip_id: String,
    pub size_label: String,
    pub is_in_mux: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HdrStateDto {
    pub algo: HdrToneMapAlgo,
    pub target_nits: u32,
    pub source_peak: u32,
    pub spu_tonemap: bool,
    pub snapshot_tonemap: bool,
    pub signal_label: String,
    pub signal_short: String,
    pub is_hdr: bool,
    pub ffmpeg_libplacebo: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebStateDto {
    pub platform: &'static str,
    pub engine_ready: bool,
    pub engine_version: String,
    pub engine_error: Option<String>,
    pub bdj_ready: bool,
    pub active_region: String,
    pub menu_language: String,
    pub skip_intro_active: bool,
    pub collection_name: Option<String>,
    pub active_disc_idx: usize,
    pub discs: Vec<DiscSummaryDto>,
    pub playback: PlaybackSnapshot,
    pub hdr: HdrStateDto,
    pub export: ExportStatusDto,
    pub shots_count: usize,
    pub toast: Option<ToastDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToastDto {
    pub seq: u64,
    pub msg: String,
    pub warn: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BdInfoPlaylistDto {
    pub playlist: String,
    pub duration_label: String,
    pub size_label: String,
    pub bitrate_label: String,
    pub chapters_count: usize,
    pub quick_summary: String,
    pub full_report: String,
    pub ogm_chapters: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BdInfoResponseDto {
    pub disc_name: String,
    pub disc_size_label: String,
    pub playlists: Vec<BdInfoPlaylistDto>,
}

#[derive(Debug, Deserialize)]
pub struct PlayerCmdReq {
    pub cmd: String,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub str_value: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct HdrUpdateReq {
    pub algo: Option<HdrToneMapAlgo>,
    pub target_nits: Option<u32>,
    pub source_peak: Option<u32>,
    pub spu_tonemap: Option<bool>,
    pub snapshot_tonemap: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct HdmvExportReq {
    #[serde(default)]
    pub clips: Vec<String>,
    #[serde(default)]
    pub overlay_only: bool,
    #[serde(default = "default_true_val")]
    pub hdr_tonemap: bool,
}

fn default_true_val() -> bool {
    true
}

struct SessionInner {
    cfg: AppConfig,
    active_region: String,
    engine_ready: bool,
    engine_version: String,
    engine_error: Option<String>,
    bdj_ready: bool,
    collection: Option<DiscCollection>,
    active_disc_idx: usize,
    bdinfo_cache: Option<(PathBuf, BdInfoReport)>,
    skip_intro_active: bool,
    skip_intro_started: Option<Instant>,
    export_status: ExportStatusDto,
    export_cancel: Option<Arc<AtomicBool>>,
    toast_seq: u64,
    toast: Option<ToastDto>,
    pending_native_snap: Option<std::sync::mpsc::Sender<Result<ShotItemDto, String>>>,
    uploaded_shots: HashMap<PathBuf, UploadedImage>,
    /// 画廊 PNG 分辨率缓存：(path, mtime_secs, file_bytes) -> (w, h)，免除每次轮询重读上百个文件头
    shot_dim_cache: HashMap<(PathBuf, u64, u64), (u32, u32)>,
}

/// 平台自适应解码策略：Windows WebUI 复用 D3D11VA 硬解（大幅降低 4K HEVC 内存与 CPU）；Linux 无头走限线程软解。
#[inline]
fn preferred_web_hw_decode(cfg: &AppConfig) -> HwDecodeMode {
    #[cfg(windows)]
    {
        cfg.hw_decode
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        HwDecodeMode::Software
    }
}

/// 极速抽样 FNV-1a 64-bit 帧指纹（采样约 4500 像素点，<0.04ms），用于识别静态菜单/暂停画面并跳过无谓的 JPEG 重编码。
#[inline]
fn sample_rgba_hash(rgba: &[u8], w: u32, h: u32) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325 ^ ((w as u64) << 32) ^ (h as u64);
    let total_px = rgba.len() / 4;
    if total_px == 0 {
        return hash;
    }
    let step = (total_px / 4096).max(1);
    let mut i = 0usize;
    while i < total_px {
        let o = i * 4;
        let v = u32::from_ne_bytes([rgba[o], rgba[o + 1], rgba[o + 2], 0]) as u64;
        hash ^= v;
        hash = hash.wrapping_mul(0x100000001b3);
        i += step;
    }
    hash
}

pub struct WebAppState {
    pub auth: AuthManager,
    pub sandbox: RootSandbox,
    pub shots_root: PathBuf,
    headless: Option<Arc<HeadlessHost>>,
    worker: Mutex<Option<VlcWorker>>,
    inner: Mutex<SessionInner>,
    pub latest_frame: Mutex<LatestFrame>,
    pub frame_notify: Notify,
    last_view_ms: AtomicU64,
    capturing_native: AtomicBool,
    shutdown_flag: AtomicBool,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl WebAppState {
    pub fn create(
        roots: Vec<PathBuf>,
        password: Option<String>,
        shots_dir_override: Option<PathBuf>,
        region_override: Option<String>,
    ) -> Arc<Self> {
        let mut cfg = load_config();
        if let Some(reg) = region_override {
            let up = reg.trim().to_ascii_uppercase();
            if matches!(up.as_str(), "A" | "B" | "C") {
                cfg.bluray_region = up;
            }
        }
        crate::d3d11_spu_fix::set_hdr_tonemap_params(HdrToneMapParams {
            algo: cfg.hdr_tonemap_algo,
            target_nits: cfg.hdr_target_nits as f32,
            source_peak: cfg.hdr_source_peak as f32,
        });
        crate::d3d11_spu_fix::set_hdr_spu_tonemap(cfg.hdr_spu_tonemap);

        let shots_root = shots_dir_override.unwrap_or_else(|| PathBuf::from(&cfg.shots_dir));
        let _ = fs::create_dir_all(&shots_root);

        let active_region = cfg.bluray_region.clone();
        let mut init_err = None;
        let headless = match HeadlessHost::create(1280, 720) {
            Ok(h) => Some(Arc::new(h)),
            Err(e) => {
                init_err = Some(e);
                None
            }
        };

        let worker = if let Some(ref host) = headless {
            let opts = EngineOptions {
                custom_vlc: (!cfg.custom_vlc.is_empty()).then(|| cfg.custom_vlc.clone()),
                custom_java: (!cfg.custom_java.is_empty()).then(|| cfg.custom_java.clone()),
                bluray_region: active_region.clone(),
                menu_language: cfg.menu_language.clone(),
                hw_decode: preferred_web_hw_decode(&cfg),
                disc_caching_ms: cfg.disc_caching_ms,
                hdr_output_mode: HdrOutputMode::ForceSdr,
                headless_audio_dummy: true,
            };
            Some(VlcWorker::spawn(host.window_handle(), opts, Arc::new(|| {})))
        } else {
            None
        };

        let state = Arc::new(Self {
            auth: AuthManager::new(password),
            sandbox: RootSandbox::new(roots),
            shots_root,
            headless,
            worker: Mutex::new(worker),
            inner: Mutex::new(SessionInner {
                cfg,
                active_region,
                engine_ready: false,
                engine_version: "初始化中...".to_string(),
                engine_error: init_err,
                bdj_ready: false,
                collection: None,
                active_disc_idx: 0,
                bdinfo_cache: None,
                skip_intro_active: false,
                skip_intro_started: None,
                export_status: ExportStatusDto::default(),
                export_cancel: None,
                toast_seq: 0,
                toast: None,
                pending_native_snap: None,
                uploaded_shots: HashMap::new(),
                shot_dim_cache: HashMap::new(),
            }),
            latest_frame: Mutex::new(LatestFrame::default()),
            frame_notify: Notify::new(),
            last_view_ms: AtomicU64::new(0),
            capturing_native: AtomicBool::new(false),
            shutdown_flag: AtomicBool::new(false),
        });

        // 后台线程 1：轮询 VlcWorker 事件与跳过片头自动刹停
        let st_ev = Arc::clone(&state);
        thread::spawn(move || st_ev.event_loop());

        // 后台线程 2：按需抓帧（有浏览器活跃查看时 ~15fps 推流，无人查看自动休眠 0% CPU）
        let st_cap = Arc::clone(&state);
        thread::spawn(move || st_cap.capture_loop());

        state
    }

    pub fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::Release);
        if let Ok(mut w) = self.worker.lock() {
            *w = None;
        }
    }

    pub fn touch_viewer(&self) {
        self.last_view_ms.store(now_epoch_ms(), Ordering::Relaxed);
    }

    fn set_toast_locked(inner: &mut SessionInner, msg: impl Into<String>, warn: bool) {
        inner.toast_seq += 1;
        inner.toast = Some(ToastDto {
            seq: inner.toast_seq,
            msg: msg.into(),
            warn,
        });
    }

    fn event_loop(self: Arc<Self>) {
        while !self.shutdown_flag.load(Ordering::Acquire) {
            let mut events = Vec::new();
            let snap = {
                if let Ok(w_guard) = self.worker.lock() {
                    if let Some(ref w) = *w_guard {
                        while let Ok(ev) = w.event_rx.try_recv() {
                            events.push(ev);
                        }
                        Some(w.snapshot())
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if !events.is_empty() {
                if let Ok(mut inner) = self.inner.lock() {
                    for ev in events {
                        match ev {
                            VlcEvent::EngineReady {
                                vlc_version,
                                bdj_ready,
                                ..
                            } => {
                                inner.engine_ready = true;
                                inner.engine_version = vlc_version;
                                inner.bdj_ready = bdj_ready;
                                inner.engine_error = None;
                            }
                            VlcEvent::EngineError(err) => {
                                inner.engine_ready = false;
                                inner.engine_error = Some(err);
                            }
                            VlcEvent::Toast { msg, warn, .. } => {
                                Self::set_toast_locked(&mut inner, msg, warn);
                            }
                            VlcEvent::SnapshotDone(sr) => {
                                let name = sr
                                    .path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("shot.png")
                                    .to_string();
                                let dto = ShotItemDto {
                                    name: name.clone(),
                                    rel_path: name,
                                    width: sr.width,
                                    height: sr.height,
                                    file_bytes: sr.file_bytes,
                                    size_label: format_bytes(sr.file_bytes),
                                    time_label: sr.time_label,
                                    is_hdmv_export: false,
                                    uploaded: None,
                                };
                                let hdr_note = if sr.hdr_mapped { " (HDR→SDR)" } else { "" };
                                Self::set_toast_locked(
                                    &mut inner,
                                    format!("已保存原生无损截图 {}×{}{hdr_note}", sr.width, sr.height),
                                    false,
                                );
                                if let Some(tx) = inner.pending_native_snap.take() {
                                    let _ = tx.send(Ok(dto));
                                }
                            }
                            VlcEvent::ExistingShotsLoaded { .. } => {}
                        }
                    }
                }
            }

            // 跳过片头自动刹停检测
            if let Some(pb) = snap {
                let mut should_stop_skip = false;
                if let Ok(mut inner) = self.inner.lock() {
                    if inner.skip_intro_active {
                        let elapsed = inner
                            .skip_intro_started
                            .map(|t| t.elapsed())
                            .unwrap_or_default();
                        let in_menu = pb
                            .titles
                            .iter()
                            .find(|t| t.index == pb.cur_title)
                            .map(|t| t.is_menu)
                            .unwrap_or(false)
                            || (pb.playing && pb.length_ms <= 0 && elapsed > Duration::from_secs(2));
                        if (in_menu && elapsed > Duration::from_millis(1200))
                            || elapsed > Duration::from_secs(22)
                        {
                            inner.skip_intro_active = false;
                            inner.skip_intro_started = None;
                            Self::set_toast_locked(&mut inner, "已到达菜单，恢复正常速度", false);
                            should_stop_skip = true;
                        }
                    }
                }
                if should_stop_skip {
                    self.send_vlc(VlcCmd::SetRate(1.0));
                }
            }

            thread::sleep(Duration::from_millis(100));
        }
    }

    fn capture_loop(self: Arc<Self>) {
        let mut seq = 0u64;
        let mut last_hash: u64 = 0;
        let mut has_last = false;
        let mut was_active = false;
        let mut rgba_buf: Vec<u8> = Vec::new();
        let mut rgb_buf: Vec<u8> = Vec::new();
        let mut jpeg_buf: Vec<u8> = Vec::new();

        while !self.shutdown_flag.load(Ordering::Acquire) {
            let active_viewer =
                now_epoch_ms().saturating_sub(self.last_view_ms.load(Ordering::Relaxed)) < 5000;
            let has_disc = self
                .inner
                .lock()
                .map(|g| g.collection.is_some())
                .unwrap_or(false);

            if active_viewer && has_disc && !self.capturing_native.load(Ordering::Acquire) {
                was_active = true;
                if let Some(ref host) = self.headless {
                    if let Some((w, h)) = host.capture_rgba_into(&mut rgba_buf) {
                        // Linux 软解无 D3D11 Shader：若检测到当前为 HDR10 信号且开启映射，执行 CPU 同源映射
                        #[cfg(not(windows))]
                        {
                            let kind = crate::d3d11_spu_fix::current_hdr_kind();
                            let params = crate::d3d11_spu_fix::get_hdr_tonemap_params();
                            if kind.is_hdr() && params.algo != HdrToneMapAlgo::Off {
                                tonemap_rgba8_inplace(&mut rgba_buf, w, kind, params);
                            }
                        }

                        // 静态菜单/暂停画面零变更检测：哈希一致直接跳过 RGB 转换与 JPEG 编码（降 90%+ CPU）
                        let cur_hash = sample_rgba_hash(&rgba_buf, w, h);
                        let frame_empty = self
                            .latest_frame
                            .lock()
                            .map(|lf| lf.jpeg.is_empty())
                            .unwrap_or(true);
                        if !has_last || frame_empty || cur_hash != last_hash {
                            let need_rgb = (w as usize) * (h as usize) * 3;
                            rgb_buf.clear();
                            if rgb_buf.capacity() < need_rgb {
                                rgb_buf.reserve(need_rgb - rgb_buf.capacity());
                            }
                            for px in rgba_buf.chunks_exact(4) {
                                rgb_buf.push(px[0]);
                                rgb_buf.push(px[1]);
                                rgb_buf.push(px[2]);
                            }
                            jpeg_buf.clear();
                            let mut enc = JpegEncoder::new_with_quality(&mut jpeg_buf, 80);
                            if enc
                                .encode(&rgb_buf, w, h, ColorType::Rgb8.into())
                                .is_ok()
                            {
                                seq += 1;
                                last_hash = cur_hash;
                                has_last = true;
                                if let Ok(mut lf) = self.latest_frame.lock() {
                                    lf.seq = seq;
                                    lf.width = w;
                                    lf.height = h;
                                    lf.jpeg.clear();
                                    lf.jpeg.extend_from_slice(&jpeg_buf);
                                }
                                self.frame_notify.notify_waiters();
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(83));
            } else {
                // 休眠或关闭原盘时立即收缩大块帧缓冲与平台 GDI 缓存，归还堆页给操作系统
                if was_active {
                    was_active = false;
                    has_last = false;
                    rgba_buf.clear();
                    rgba_buf.shrink_to(0);
                    rgb_buf.clear();
                    rgb_buf.shrink_to(0);
                    jpeg_buf.clear();
                    jpeg_buf.shrink_to(0);
                    if let Some(ref host) = self.headless {
                        host.release_preview_cache();
                    }
                    if !has_disc {
                        if let Ok(mut lf) = self.latest_frame.lock() {
                            lf.jpeg.clear();
                            lf.jpeg.shrink_to(0);
                        }
                    }
                    crate::vlc::trim_process_memory();
                }
                thread::sleep(Duration::from_millis(220));
            }
        }
    }

    fn send_vlc(&self, cmd: VlcCmd) {
        if let Ok(w) = self.worker.lock() {
            if let Some(ref worker) = *w {
                worker.send(cmd);
            }
        }
    }

    pub fn current_shot_dir(&self) -> PathBuf {
        let name = self
            .inner
            .lock()
            .ok()
            .and_then(|g| {
                g.collection
                    .as_ref()
                    .and_then(|c| c.discs.get(g.active_disc_idx))
                    .map(|d| sanitize_filename(&d.name))
            })
            .unwrap_or_else(|| "Default".to_string());
        let dir = self.shots_root.join(name);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    pub fn open_disc_path(&self, raw_path: &str) -> Result<WebStateDto, String> {
        let allowed = self.sandbox.resolve_allowed(raw_path)?;
        let col = resolve_disc_collection(&allowed, None)
            .ok_or_else(|| "所选目录或文件不是有效的 Blu-ray / DVD / ISO 原盘".to_string())?;
        {
            let mut inner = self.inner.lock().map_err(|_| "状态锁异常")?;
            inner.collection = Some(col);
            inner.active_disc_idx = 0;
            inner.bdinfo_cache = None;
            inner.export_status = ExportStatusDto::default();
            inner.skip_intro_active = false;
            inner.skip_intro_started = None;
        }
        self.activate_disc(0)?;
        Ok(self.get_state())
    }

    pub fn activate_disc(&self, index: usize) -> Result<(), String> {
        let (disc, need_reload_region, new_opts, mrl) = {
            let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
            let d = {
                let Some(ref col) = inner.collection else {
                    return Err("当前未打开原盘".to_string());
                };
                if index >= col.discs.len() {
                    return Err("碟片索引越界".to_string());
                }
                col.discs[index].clone()
            };
            inner.active_disc_idx = index;
            inner.bdinfo_cache = None;
            inner.skip_intro_active = false;
            inner.skip_intro_started = None;

            // 自动锁区匹配
            let mut target_reg = inner.active_region.clone();
            if inner.cfg.auto_match_region {
                if let Some(ref meta) = d.bdmv_meta {
                    if meta.region_lock.is_locked() && !meta.region_lock.allows_region(&target_reg) {
                        if let Some(best) = meta.region_lock.preferred_region() {
                            target_reg = best.to_string();
                        }
                    }
                }
            }
            let need_reload = !target_reg.eq_ignore_ascii_case(&inner.active_region);
            inner.active_region = target_reg.clone();

            // 非 Windows 平台：依据 BDMV 元数据提前标记 UHD HDR 信号
            #[cfg(not(windows))]
            {
                let is_hdr = d.is_uhd
                    || d.bdmv_meta
                        .as_ref()
                        .map(|m| m.video_codec.to_ascii_uppercase().contains("HEVC"))
                        .unwrap_or(false);
                crate::d3d11_spu_fix::set_detected_hdr_kind(if is_hdr {
                    HdrSignalKind::Hdr10Pq
                } else {
                    HdrSignalKind::Sdr
                });
            }

            let opts = EngineOptions {
                custom_vlc: (!inner.cfg.custom_vlc.is_empty()).then(|| inner.cfg.custom_vlc.clone()),
                custom_java: (!inner.cfg.custom_java.is_empty()).then(|| inner.cfg.custom_java.clone()),
                bluray_region: target_reg,
                menu_language: inner.cfg.menu_language.clone(),
                hw_decode: preferred_web_hw_decode(&inner.cfg),
                disc_caching_ms: inner.cfg.disc_caching_ms,
                hdr_output_mode: HdrOutputMode::ForceSdr,
                headless_audio_dummy: true,
            };
            Self::set_toast_locked(&mut inner, format!("已加载: {}", d.short_label), false);
            (d.clone(), need_reload, opts, d.mrl)
        };

        if let Ok(mut lf) = self.latest_frame.lock() {
            lf.jpeg.clear();
        }
        let _ = disc;
        if need_reload_region {
            self.send_vlc(VlcCmd::ReloadEngine {
                opts: new_opts,
                reopen_mrl: Some(mrl),
                volume: 0,
                muted: true,
            });
        } else {
            self.send_vlc(VlcCmd::OpenMrl {
                mrl,
                volume: 0,
                muted: true,
            });
        }
        Ok(())
    }

    pub fn close_disc(&self) {
        self.send_vlc(VlcCmd::Stop);
        if let Ok(mut inner) = self.inner.lock() {
            inner.collection = None;
            inner.active_disc_idx = 0;
            inner.bdinfo_cache = None;
            inner.skip_intro_active = false;
            inner.skip_intro_started = None;
            inner.export_status = ExportStatusDto::default();
            inner.uploaded_shots.clear();
            inner.shot_dim_cache.clear();
        }
        if let Ok(mut lf) = self.latest_frame.lock() {
            lf.jpeg.clear();
            lf.jpeg.shrink_to(0);
        }
        if let Some(ref host) = self.headless {
            host.release_preview_cache();
        }
        crate::vlc::trim_process_memory();
    }

    pub fn handle_mouse(&self, action: &str, x: f32, y: f32) {
        self.touch_viewer();
        let Some(ref host) = self.headless else { return };
        match action {
            "click" => host.send_mouse_click(x, y),
            _ => host.send_mouse_move(x, y),
        }
    }

    pub fn handle_player_cmd(&self, req: PlayerCmdReq) -> Result<(), String> {
        self.touch_viewer();
        match req.cmd.as_str() {
            "toggle_pause" => self.send_vlc(VlcCmd::TogglePause),
            "stop" => self.send_vlc(VlcCmd::Stop),
            "next_frame" => self.send_vlc(VlcCmd::NextFrame),
            "top_menu" => self.send_vlc(VlcCmd::GotoTopMenu),
            "seek_pos" => {
                if let Some(p) = req.value {
                    self.send_vlc(VlcCmd::SetPosition(p as f32));
                }
            }
            "seek_delta" => {
                if let Some(ms) = req.value {
                    self.send_vlc(VlcCmd::SeekDeltaMs(ms as i64));
                }
            }
            "set_rate" => {
                if let Some(r) = req.value {
                    self.send_vlc(VlcCmd::SetRate((r as f32).clamp(0.25, 8.0)));
                }
            }
            "navigate" => {
                let code = match req.str_value.as_deref().unwrap_or("") {
                    "up" => NAV_UP,
                    "down" => NAV_DOWN,
                    "left" => NAV_LEFT,
                    "right" => NAV_RIGHT,
                    "popup" => NAV_POPUP,
                    _ => NAV_ACTIVATE,
                };
                self.send_vlc(VlcCmd::Navigate(code));
            }
            "set_title" => {
                if let Some(t) = req.value {
                    self.send_vlc(VlcCmd::SetTitle(t as i32));
                }
            }
            "set_chapter" => {
                if let Some(c) = req.value {
                    self.send_vlc(VlcCmd::SetChapter(c as i32));
                }
            }
            "set_audio" => {
                if let Some(a) = req.value {
                    self.send_vlc(VlcCmd::SetAudioTrack(a as i32));
                }
            }
            "set_spu" => {
                if let Some(s) = req.value {
                    self.send_vlc(VlcCmd::SetSpuTrack(s as i32));
                }
            }
            "skip_intro" => {
                let activate = {
                    let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
                    inner.skip_intro_active = !inner.skip_intro_active;
                    if inner.skip_intro_active {
                        inner.skip_intro_started = Some(Instant::now());
                        Self::set_toast_locked(&mut inner, "正在 8× 极速跳过片头...", false);
                    } else {
                        inner.skip_intro_started = None;
                        Self::set_toast_locked(&mut inner, "已取消跳过片头", false);
                    }
                    inner.skip_intro_active
                };
                self.send_vlc(VlcCmd::SetRate(if activate { 8.0 } else { 1.0 }));
            }
            "set_region" => {
                let reg = req
                    .str_value
                    .as_deref()
                    .unwrap_or("A")
                    .trim()
                    .to_ascii_uppercase();
                if !matches!(reg.as_str(), "A" | "B" | "C") {
                    return Err("区域码须为 A / B / C".to_string());
                }
                let (opts, mrl) = {
                    let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
                    inner.active_region = reg.clone();
                    inner.cfg.bluray_region = reg.clone();
                    save_config(&inner.cfg);
                    let mrl = inner
                        .collection
                        .as_ref()
                        .and_then(|c| c.discs.get(inner.active_disc_idx))
                        .map(|d| d.mrl.clone());
                    let opts = EngineOptions {
                        custom_vlc: (!inner.cfg.custom_vlc.is_empty())
                            .then(|| inner.cfg.custom_vlc.clone()),
                        custom_java: (!inner.cfg.custom_java.is_empty())
                            .then(|| inner.cfg.custom_java.clone()),
                        bluray_region: reg,
                        menu_language: inner.cfg.menu_language.clone(),
                        hw_decode: preferred_web_hw_decode(&inner.cfg),
                        disc_caching_ms: inner.cfg.disc_caching_ms,
                        hdr_output_mode: HdrOutputMode::ForceSdr,
                        headless_audio_dummy: true,
                    };
                    (opts, mrl)
                };
                self.send_vlc(VlcCmd::ReloadEngine {
                    opts,
                    reopen_mrl: mrl,
                    volume: 0,
                    muted: true,
                });
            }
            "set_lang" => {
                let lang = req.str_value.unwrap_or_default().trim().to_string();
                let (opts, mrl) = {
                    let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
                    inner.cfg.menu_language = lang.clone();
                    save_config(&inner.cfg);
                    let mrl = inner
                        .collection
                        .as_ref()
                        .and_then(|c| c.discs.get(inner.active_disc_idx))
                        .map(|d| d.mrl.clone());
                    let opts = EngineOptions {
                        custom_vlc: (!inner.cfg.custom_vlc.is_empty())
                            .then(|| inner.cfg.custom_vlc.clone()),
                        custom_java: (!inner.cfg.custom_java.is_empty())
                            .then(|| inner.cfg.custom_java.clone()),
                        bluray_region: inner.active_region.clone(),
                        menu_language: lang,
                        hw_decode: preferred_web_hw_decode(&inner.cfg),
                        disc_caching_ms: inner.cfg.disc_caching_ms,
                        hdr_output_mode: HdrOutputMode::ForceSdr,
                        headless_audio_dummy: true,
                    };
                    (opts, mrl)
                };
                self.send_vlc(VlcCmd::ReloadEngine {
                    opts,
                    reopen_mrl: mrl,
                    volume: 0,
                    muted: true,
                });
            }
            other => return Err(format!("未知控制指令: {other}")),
        }
        Ok(())
    }

    pub fn update_hdr(&self, req: HdrUpdateReq) -> Result<HdrStateDto, String> {
        let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
        if let Some(a) = req.algo {
            inner.cfg.hdr_tonemap_algo = a;
        }
        if let Some(n) = req.target_nits {
            inner.cfg.hdr_target_nits = n.clamp(60, 350);
        }
        if let Some(p) = req.source_peak {
            inner.cfg.hdr_source_peak = p.clamp(400, 10000);
        }
        if let Some(s) = req.spu_tonemap {
            inner.cfg.hdr_spu_tonemap = s;
        }
        if let Some(sn) = req.snapshot_tonemap {
            inner.cfg.hdr_snapshot_tonemap = sn;
        }
        crate::d3d11_spu_fix::set_hdr_tonemap_params(HdrToneMapParams {
            algo: inner.cfg.hdr_tonemap_algo,
            target_nits: inner.cfg.hdr_target_nits as f32,
            source_peak: inner.cfg.hdr_source_peak as f32,
        });
        crate::d3d11_spu_fix::set_hdr_spu_tonemap(inner.cfg.hdr_spu_tonemap);
        save_config(&inner.cfg);
        Ok(Self::build_hdr_dto(&inner.cfg))
    }

    pub fn take_capture(&self, mode: CaptureMode) -> Result<ShotItemDto, String> {
        self.touch_viewer();
        let pb = self.playback_snapshot();
        let (
            disc_name,
            hdr_snap,
            is_bdj,
            main_secs,
            auto_upload,
            host_cfg,
            opt_enabled,
            opt_level,
            opt_path,
        ) = {
            let inner = self.inner.lock().map_err(|_| "锁异常")?;
            let disc = inner
                .collection
                .as_ref()
                .and_then(|c| c.discs.get(inner.active_disc_idx));
            let dn = disc
                .map(|d| sanitize_filename(&d.name))
                .unwrap_or_else(|| "Disc".to_string());
            let is_bdj = disc
                .map(|d| d.kind == DiscKind::BlurayBdj)
                .unwrap_or(false);
            let main_secs = disc
                .and_then(|d| d.bdmv_meta.as_ref())
                .map(|m| m.main_duration_secs)
                .unwrap_or(0.0);
            (
                dn,
                inner.cfg.hdr_snapshot_tonemap,
                is_bdj,
                main_secs,
                inner.cfg.image_host_auto_upload,
                ImageHostConfig::from_app(&inner.cfg),
                inner.cfg.png_optipng_enabled,
                inner.cfg.png_optipng_level,
                inner.cfg.optipng_path.clone(),
            )
        };

        let cur_secs = pb.length_ms as f64 / 1000.0;
        let in_menu = pb.length_ms < 2000
            || pb
                .titles
                .iter()
                .find(|t| t.index == pb.cur_title)
                .map(|t| t.is_menu)
                .unwrap_or(false)
            || (is_bdj && (cur_secs < 480.0 || (main_secs > 1800.0 && cur_secs > main_secs * 1.3)));

        let use_composite = match mode {
            CaptureMode::Composite => true,
            CaptureMode::NativeVideo => false,
            CaptureMode::Smart => in_menu,
        };

        let ts = Local::now().format("%Y%m%d_%H%M%S_%3f");
        let dir = self.current_shot_dir();
        let filename = format!("{disc_name}_{ts}.png");
        let dest = dir.join(&filename);

        let mut shot_dto = if use_composite {
            let Some(ref host) = self.headless else {
                return Err("当前未启用无头视频宿主，无法截取合成菜单".to_string());
            };
            self.capturing_native.store(true, Ordering::Release);
            #[allow(unused_mut)]
            let frame_opt = host.capture_native_rgba(pb.video_size);
            self.capturing_native.store(false, Ordering::Release);
            #[allow(unused_mut)]
            let mut frame = frame_opt
                .ok_or_else(|| "当前无有效合成视频画面可截取".to_string())?;
            #[cfg(not(windows))]
            {
                let kind = crate::d3d11_spu_fix::current_hdr_kind();
                let params = crate::d3d11_spu_fix::get_hdr_tonemap_params();
                if kind.is_hdr() && params.algo != HdrToneMapAlgo::Off {
                    tonemap_rgba8_inplace(&mut frame.rgba, frame.width, kind, params);
                }
            }
            let img = RgbaImage::from_raw(frame.width, frame.height, frame.rgba)
                .ok_or_else(|| "构造图像缓冲失败".to_string())?;
            // 原子落盘：先写 .tmp 再 rename 为 .png，彻底杜绝前端轮询读取半截文件
            let tmp_dest = dir.join(format!(".{filename}.tmp"));
            img.save_with_format(&tmp_dest, image::ImageFormat::Png)
                .map_err(|e| {
                    let _ = fs::remove_file(&tmp_dest);
                    format!("保存 PNG 失败: {e}")
                })?;
            if fs::rename(&tmp_dest, &dest).is_err() {
                fs::copy(&tmp_dest, &dest).map_err(|e| {
                    let _ = fs::remove_file(&tmp_dest);
                    format!("落盘 PNG 失败: {e}")
                })?;
                let _ = fs::remove_file(&tmp_dest);
            }
            drop(img);
            crate::vlc::trim_process_memory();
            let file_bytes = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            if let Ok(mut inner) = self.inner.lock() {
                Self::set_toast_locked(
                    &mut inner,
                    format!("已截取原分辨率含菜单无损图 {}×{}", frame.width, frame.height),
                    false,
                );
            }
            ShotItemDto {
                name: filename.clone(),
                rel_path: filename,
                width: frame.width,
                height: frame.height,
                file_bytes,
                size_label: format_bytes(file_bytes),
                time_label: Local::now().format("%H:%M:%S").to_string(),
                is_hdmv_export: false,
                uploaded: None,
            }
        } else {
            let (tx, rx) = std::sync::mpsc::channel();
            {
                let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
                inner.pending_native_snap = Some(tx);
            }
            self.send_vlc(VlcCmd::TakeSnapshot {
                dest: dest.clone(),
                copy_clipboard: false,
                hdr_tonemap: hdr_snap,
            });
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(dto)) => dto,
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    if let Ok(mut inner) = self.inner.lock() {
                        inner.pending_native_snap = None;
                    }
                    return Err(
                        "等待原生视频帧截图超时，请确认正在播放正片或切换为含菜单截图".to_string(),
                    );
                }
            }
        };

        if opt_enabled {
            if auto_upload {
                if let Ok(res) = crate::png_opt::optimize_png_file(&dest, opt_level, &opt_path) {
                    shot_dto.file_bytes = res.after_bytes;
                    shot_dto.size_label = format_bytes(res.after_bytes);
                }
            } else {
                let p_bg = dest.clone();
                let bin_bg = opt_path.clone();
                std::thread::spawn(move || {
                    let _ = crate::png_opt::optimize_png_file(&p_bg, opt_level, &bin_bg);
                });
            }
        }

        if auto_upload {
            if let Ok(uploaded) = image_host::upload_image_file(&dest, &host_cfg) {
                if let Ok(mut inner) = self.inner.lock() {
                    inner.uploaded_shots.insert(dest.clone(), uploaded.clone());
                }
                shot_dto.uploaded = Some(uploaded);
            }
        }

        Ok(shot_dto)
    }

    pub fn get_image_host_dto(&self) -> ImageHostDto {
        let Ok(inner) = self.inner.lock() else {
            return ImageHostDto {
                provider: ImageHostProvider::default(),
                endpoint: String::new(),
                api_key_set: false,
                field_name: "file".to_string(),
                custom_header: String::new(),
                json_path: String::new(),
                proxy: String::new(),
                link_format: ImageLinkFormat::default(),
                auto_upload: false,
                slowpics_cookie_set: false,
                slowpics_browser_id: String::new(),
            };
        };
        Self::build_image_host_dto(&inner.cfg)
    }

    fn build_image_host_dto(cfg: &AppConfig) -> ImageHostDto {
        ImageHostDto {
            provider: cfg.image_host_provider,
            endpoint: cfg.image_host_endpoint.clone(),
            api_key_set: !cfg.image_host_api_key.trim().is_empty(),
            field_name: cfg.image_host_field_name.clone(),
            custom_header: cfg.image_host_custom_header.clone(),
            json_path: cfg.image_host_json_path.clone(),
            proxy: cfg.image_host_proxy.clone(),
            link_format: cfg.image_host_link_format,
            auto_upload: cfg.image_host_auto_upload,
            slowpics_cookie_set: !cfg.slowpics_cookie.trim().is_empty(),
            slowpics_browser_id: cfg.slowpics_browser_id.clone(),
        }
    }

    pub fn update_image_host(&self, req: ImageHostUpdateReq) -> Result<ImageHostDto, String> {
        let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
        Self::apply_image_host_req(&mut inner.cfg, req);
        inner.cfg.sanitize();
        save_config(&inner.cfg);
        Self::set_toast_locked(&mut inner, "图床配置已保存", false);
        Ok(Self::build_image_host_dto(&inner.cfg))
    }

    fn apply_image_host_req(cfg: &mut AppConfig, req: ImageHostUpdateReq) {
        if let Some(p) = req.provider {
            cfg.image_host_provider = p;
        }
        if let Some(ep) = req.endpoint {
            cfg.image_host_endpoint = ep;
        }
        if req.clear_api_key {
            cfg.image_host_api_key.clear();
        } else if let Some(k) = req.api_key {
            if !k.trim().is_empty() {
                cfg.image_host_api_key = k;
            }
        }
        if let Some(f) = req.field_name {
            cfg.image_host_field_name = f;
        }
        if let Some(h) = req.custom_header {
            cfg.image_host_custom_header = h;
        }
        if let Some(jp) = req.json_path {
            cfg.image_host_json_path = jp;
        }
        if let Some(pr) = req.proxy {
            cfg.image_host_proxy = pr;
        }
        if let Some(fmt) = req.link_format {
            cfg.image_host_link_format = fmt;
        }
        if let Some(au) = req.auto_upload {
            cfg.image_host_auto_upload = au;
        }
        let mut slowpics_changed = false;
        if req.clear_slowpics_cookie {
            cfg.slowpics_cookie.clear();
            slowpics_changed = true;
        } else if let Some(ck) = req.slowpics_cookie {
            if !ck.trim().is_empty() {
                cfg.slowpics_cookie = ck.trim().to_string();
                slowpics_changed = true;
            }
        }
        if let Some(bid) = req.slowpics_browser_id {
            let trimmed = bid.trim().to_string();
            if cfg.slowpics_browser_id != trimmed {
                cfg.slowpics_browser_id = trimmed;
                slowpics_changed = true;
            }
        }
        if slowpics_changed {
            image_host::invalidate_slowpics_session();
        }
    }

    pub fn verify_slowpics_cookie(
        &self,
        cookie_override: Option<String>,
        proxy_override: Option<String>,
    ) -> Result<bool, String> {
        let mut host_cfg = {
            let inner = self.inner.lock().map_err(|_| "锁异常")?;
            ImageHostConfig::from_app(&inner.cfg)
        };
        if let Some(ck) = cookie_override {
            if !ck.trim().is_empty() {
                host_cfg.slowpics_cookie = ck.trim().to_string();
            }
        }
        if let Some(pr) = proxy_override {
            if !pr.trim().is_empty() {
                host_cfg.proxy = pr.trim().to_string();
            }
        }
        image_host::verify_slowpics_login(&host_cfg)
    }

    fn build_settings_dto(&self, inner: &SessionInner) -> WebSettingsDto {
        WebSettingsDto {
            capture_mode: inner.cfg.capture_mode,
            png_optipng_enabled: inner.cfg.png_optipng_enabled,
            png_optipng_level: inner.cfg.png_optipng_level,
            optipng_version: crate::png_opt::detect_optipng_version_cached(&inner.cfg.optipng_path),
            shots_dir: self.shots_root.to_string_lossy().to_string(),
            bluray_region: inner.active_region.clone(),
            auto_match_region: inner.cfg.auto_match_region,
            auto_skip_intro: inner.cfg.auto_skip_intro,
            menu_language: inner.cfg.menu_language.clone(),
            disc_caching_ms: inner.cfg.disc_caching_ms,
            hdr: Self::build_hdr_dto(&inner.cfg),
            image_host: Self::build_image_host_dto(&inner.cfg),
        }
    }

    pub fn get_settings_dto(&self) -> Result<WebSettingsDto, String> {
        let inner = self.inner.lock().map_err(|_| "锁异常")?;
        Ok(self.build_settings_dto(&inner))
    }

    pub fn update_settings(&self, req: WebSettingsUpdateReq) -> Result<WebSettingsDto, String> {
        let mut reload_job: Option<(EngineOptions, Option<String>)> = None;
        let dto = {
            let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
            let mut engine_dirty = false;

            if let Some(mode) = req.capture_mode {
                inner.cfg.capture_mode = mode;
            }
            if let Some(en) = req.png_optipng_enabled {
                inner.cfg.png_optipng_enabled = en;
            }
            if let Some(lv) = req.png_optipng_level {
                inner.cfg.png_optipng_level = lv.clamp(1, 5);
            }
            if let Some(reg) = req.bluray_region {
                let norm = match reg.trim().to_ascii_uppercase().as_str() {
                    "B" => "B",
                    "C" => "C",
                    _ => "A",
                };
                if inner.active_region != norm || inner.cfg.bluray_region != norm {
                    inner.active_region = norm.to_string();
                    inner.cfg.bluray_region = norm.to_string();
                    engine_dirty = true;
                }
            }
            if let Some(am) = req.auto_match_region {
                inner.cfg.auto_match_region = am;
            }
            if let Some(asi) = req.auto_skip_intro {
                inner.cfg.auto_skip_intro = asi;
            }
            if let Some(lang) = req.menu_language {
                let norm = lang.trim().to_ascii_lowercase();
                if inner.cfg.menu_language != norm {
                    inner.cfg.menu_language = norm;
                    engine_dirty = true;
                }
            }
            if let Some(ms) = req.disc_caching_ms {
                let clamped = ms.clamp(150, 3000);
                if inner.cfg.disc_caching_ms != clamped {
                    inner.cfg.disc_caching_ms = clamped;
                    engine_dirty = true;
                }
            }
            if let Some(hdr) = req.hdr {
                if let Some(a) = hdr.algo {
                    inner.cfg.hdr_tonemap_algo = a;
                }
                if let Some(n) = hdr.target_nits {
                    inner.cfg.hdr_target_nits = n.clamp(60, 350);
                }
                if let Some(p) = hdr.source_peak {
                    inner.cfg.hdr_source_peak = p.clamp(400, 10000);
                }
                if let Some(s) = hdr.spu_tonemap {
                    inner.cfg.hdr_spu_tonemap = s;
                }
                if let Some(sn) = hdr.snapshot_tonemap {
                    inner.cfg.hdr_snapshot_tonemap = sn;
                }
                crate::d3d11_spu_fix::set_hdr_tonemap_params(HdrToneMapParams {
                    algo: inner.cfg.hdr_tonemap_algo,
                    target_nits: inner.cfg.hdr_target_nits as f32,
                    source_peak: inner.cfg.hdr_source_peak as f32,
                });
                crate::d3d11_spu_fix::set_hdr_spu_tonemap(inner.cfg.hdr_spu_tonemap);
            }
            if let Some(ih) = req.image_host {
                Self::apply_image_host_req(&mut inner.cfg, ih);
            }

            inner.cfg.sanitize();
            save_config(&inner.cfg);

            if engine_dirty {
                let mrl = inner
                    .collection
                    .as_ref()
                    .and_then(|c| c.discs.get(inner.active_disc_idx))
                    .map(|d| d.mrl.clone());
                let opts = EngineOptions {
                    custom_vlc: (!inner.cfg.custom_vlc.is_empty())
                        .then(|| inner.cfg.custom_vlc.clone()),
                    custom_java: (!inner.cfg.custom_java.is_empty())
                        .then(|| inner.cfg.custom_java.clone()),
                    bluray_region: inner.active_region.clone(),
                    menu_language: inner.cfg.menu_language.clone(),
                    hw_decode: preferred_web_hw_decode(&inner.cfg),
                    disc_caching_ms: inner.cfg.disc_caching_ms,
                    hdr_output_mode: HdrOutputMode::ForceSdr,
                    headless_audio_dummy: true,
                };
                reload_job = Some((opts, mrl));
            }
            Self::set_toast_locked(&mut inner, "设置已保存", false);
            self.build_settings_dto(&inner)
        };

        if let Some((opts, mrl)) = reload_job {
            self.send_vlc(VlcCmd::ReloadEngine {
                opts,
                reopen_mrl: mrl,
                volume: 0,
                muted: true,
            });
        }
        Ok(dto)
    }

    pub fn upload_shot(&self, rel: &str, force: bool) -> Result<UploadedImage, String> {
        let path = self.resolve_shot_file(rel)?;
        let (host_cfg, cached) = {
            let inner = self.inner.lock().map_err(|_| "锁异常")?;
            let cfg = ImageHostConfig::from_app(&inner.cfg);
            let hit = (!force).then(|| inner.uploaded_shots.get(&path).cloned()).flatten();
            (cfg, hit)
        };
        if let Some(mut u) = cached {
            u.formatted = u.format_with(host_cfg.link_format);
            return Ok(u);
        }
        let uploaded = image_host::upload_image_file(&path, &host_cfg)?;
        if let Ok(mut inner) = self.inner.lock() {
            inner.uploaded_shots.insert(path, uploaded.clone());
        }
        Ok(uploaded)
    }

    pub fn upload_shots_batch(&self, rel_paths: Vec<String>) -> Result<UploadBatchResultDto, String> {
        let (host_cfg, disc_title) = {
            let inner = self.inner.lock().map_err(|_| "锁异常")?;
            let title = inner
                .collection
                .as_ref()
                .and_then(|c| c.discs.get(inner.active_disc_idx))
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "BDMenuSnap".to_string());
            (ImageHostConfig::from_app(&inner.cfg), title)
        };

        if host_cfg.provider == ImageHostProvider::SlowPics && !rel_paths.is_empty() {
            let mut resolved = Vec::with_capacity(rel_paths.len());
            let mut items = Vec::with_capacity(rel_paths.len());
            let mut err_count = 0usize;
            for rel in &rel_paths {
                match self.resolve_shot_file(rel) {
                    Ok(p) => resolved.push((rel.clone(), p)),
                    Err(e) => {
                        err_count += 1;
                        items.push(UploadBatchItemDto {
                            rel_path: rel.clone(),
                            ok: false,
                            uploaded: None,
                            error: Some(e),
                        });
                    }
                }
            }
            if resolved.is_empty() {
                return Ok(UploadBatchResultDto {
                    ok_count: 0,
                    err_count,
                    joined_text: String::new(),
                    items,
                });
            }
            let abs_paths: Vec<PathBuf> = resolved.iter().map(|(_, p)| p.clone()).collect();
            match image_host::upload_slowpics_collection(&abs_paths, &disc_title, &host_cfg) {
                Ok(mut u) => {
                    u.formatted = u.format_with(host_cfg.link_format);
                    if let Ok(mut inner) = self.inner.lock() {
                        for (_, p) in &resolved {
                            inner.uploaded_shots.insert(p.clone(), u.clone());
                        }
                    }
                    let ok_count = resolved.len();
                    for (rel, _) in resolved {
                        items.push(UploadBatchItemDto {
                            rel_path: rel,
                            ok: true,
                            uploaded: Some(u.clone()),
                            error: None,
                        });
                    }
                    return Ok(UploadBatchResultDto {
                        ok_count,
                        err_count,
                        joined_text: u.formatted,
                        items,
                    });
                }
                Err(e) => {
                    for (rel, _) in resolved {
                        err_count += 1;
                        items.push(UploadBatchItemDto {
                            rel_path: rel,
                            ok: false,
                            uploaded: None,
                            error: Some(e.clone()),
                        });
                    }
                    return Ok(UploadBatchResultDto {
                        ok_count: 0,
                        err_count,
                        joined_text: String::new(),
                        items,
                    });
                }
            }
        }

        let mut items = Vec::with_capacity(rel_paths.len());
        let mut ok_count = 0usize;
        let mut err_count = 0usize;
        let mut lines = Vec::new();
        for rel in rel_paths {
            match self.upload_shot(&rel, false) {
                Ok(mut u) => {
                    u.formatted = u.format_with(host_cfg.link_format);
                    lines.push(u.formatted.clone());
                    ok_count += 1;
                    items.push(UploadBatchItemDto {
                        rel_path: rel,
                        ok: true,
                        uploaded: Some(u),
                        error: None,
                    });
                }
                Err(e) => {
                    err_count += 1;
                    items.push(UploadBatchItemDto {
                        rel_path: rel,
                        ok: false,
                        uploaded: None,
                        error: Some(e),
                    });
                }
            }
        }
        Ok(UploadBatchResultDto {
            ok_count,
            err_count,
            joined_text: lines.join("\n"),
            items,
        })
    }

    pub fn list_shots(&self) -> Vec<ShotItemDto> {
        let root = self.current_shot_dir();
        let mut raw_files: Vec<(PathBuf, String, bool, SystemTime, u64)> = Vec::new();

        // 1) 当前原盘目录直接 PNG
        if let Ok(rd) = fs::read_dir(&root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("png"))
                    .unwrap_or(false)
                {
                    if let Ok(meta) = e.metadata() {
                        let name = e.file_name().to_string_lossy().to_string();
                        raw_files.push((
                            p,
                            name,
                            false,
                            meta.modified().unwrap_or(UNIX_EPOCH),
                            meta.len(),
                        ));
                    }
                }
            }
        }
        // 2) HDMV_AllPages 子目录导出的菜单 PNG
        let hdmv_dir = root.join("HDMV_AllPages");
        if let Ok(rd) = fs::read_dir(&hdmv_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("png"))
                    .unwrap_or(false)
                {
                    if let Ok(meta) = e.metadata() {
                        let name = e.file_name().to_string_lossy().to_string();
                        raw_files.push((
                            p,
                            format!("HDMV_AllPages/{name}"),
                            true,
                            meta.modified().unwrap_or(UNIX_EPOCH),
                            meta.len(),
                        ));
                    }
                }
            }
        }

        raw_files.sort_by(|a, b| b.3.cmp(&a.3));
        raw_files.truncate(120);

        let (uploaded_map, link_fmt, mut dim_cache) = self
            .inner
            .lock()
            .map(|g| {
                (
                    g.uploaded_shots.clone(),
                    g.cfg.image_host_link_format,
                    g.shot_dim_cache.clone(),
                )
            })
            .unwrap_or_default();

        let mut cache_dirty = false;
        let out: Vec<ShotItemDto> = raw_files
            .into_iter()
            .map(|(path, rel, is_hdmv, mtime, bytes)| {
                let mtime_secs = mtime
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let cache_key = (path.clone(), mtime_secs, bytes);
                let (w, h) = if let Some(&dims) = dim_cache.get(&cache_key) {
                    dims
                } else {
                    let dims = image::image_dimensions(&path).unwrap_or((0, 0));
                    dim_cache.insert(cache_key, dims);
                    cache_dirty = true;
                    dims
                };
                let dt: DateTime<Local> = mtime.into();
                let disp_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&rel)
                    .to_string();
                let uploaded = uploaded_map.get(&path).cloned().map(|mut u| {
                    u.formatted = u.format_with(link_fmt);
                    u
                });
                ShotItemDto {
                    name: disp_name,
                    rel_path: rel,
                    width: w,
                    height: h,
                    file_bytes: bytes,
                    size_label: format_bytes(bytes),
                    time_label: dt.format("%m-%d %H:%M").to_string(),
                    is_hdmv_export: is_hdmv,
                    uploaded,
                }
            })
            .collect();

        if cache_dirty {
            if let Ok(mut inner) = self.inner.lock() {
                if dim_cache.len() > 256 {
                    dim_cache.clear();
                }
                inner.shot_dim_cache = dim_cache;
            }
        }
        out
    }

    /// 校验画廊文件名并解析至当前原盘截图目录内（防 `..` 路径穿越）。
    pub fn resolve_shot_file(&self, rel: &str) -> Result<PathBuf, String> {
        let clean = rel.trim().replace('\\', "/");
        if clean.is_empty() || clean.contains("..") || clean.starts_with('/') {
            return Err("非法文件名".to_string());
        }
        let parts: Vec<&str> = clean.split('/').collect();
        let path = match parts.as_slice() {
            [file] => self.current_shot_dir().join(file),
            ["HDMV_AllPages", file] => self.current_shot_dir().join("HDMV_AllPages").join(file),
            _ => return Err("非法路径层级".to_string()),
        };
        if !path.is_file() {
            return Err("截图不存在".to_string());
        }
        Ok(path)
    }

    pub fn delete_shot(&self, rel: &str) -> Result<(), String> {
        let p = self.resolve_shot_file(rel)?;
        fs::remove_file(&p).map_err(|e| format!("删除截图失败: {e}"))?;
        if let Ok(mut inner) = self.inner.lock() {
            Self::set_toast_locked(&mut inner, "已删除截图", false);
        }
        Ok(())
    }

    pub fn get_bdinfo(&self) -> Result<BdInfoResponseDto, String> {
        let (bdmv_dir, disc_name, region_hint, cached) = {
            let inner = self.inner.lock().map_err(|_| "锁异常")?;
            let disc = inner
                .collection
                .as_ref()
                .and_then(|c| c.discs.get(inner.active_disc_idx))
                .ok_or_else(|| "当前未打开原盘".to_string())?;
            let bdmv = disc
                .bdmv_dir
                .clone()
                .ok_or_else(|| "当前媒体不包含 BDMV 结构，无法生成 BDInfo".to_string())?;
            let hint = disc
                .bdmv_meta
                .as_ref()
                .and_then(|m| m.region_lock.summary_label())
                .unwrap_or_default();
            let cached = inner
                .bdinfo_cache
                .as_ref()
                .filter(|(p, _)| *p == bdmv)
                .map(|(_, r)| r.clone());
            (bdmv, disc.name.clone(), hint, cached)
        };

        let report = match cached {
            Some(r) => r,
            None => {
                let r = scan_bdmv(&bdmv_dir, &disc_name, &region_hint)?;
                if let Ok(mut inner) = self.inner.lock() {
                    inner.bdinfo_cache = Some((bdmv_dir, r.clone()));
                }
                r
            }
        };

        let playlists = report
            .playlists
            .iter()
            .enumerate()
            .map(|(idx, pl)| {
                let total_s = pl.duration_secs.round() as u64;
                let dur = format!(
                    "{:02}:{:02}:{:02}",
                    total_s / 3600,
                    (total_s % 3600) / 60,
                    total_s % 60
                );
                BdInfoPlaylistDto {
                    playlist: pl.name.clone(),
                    duration_label: dur,
                    size_label: format_bytes(pl.total_bytes),
                    bitrate_label: format!("{:.2} Mbps", pl.total_bitrate_kbps as f64 / 1000.0),
                    chapters_count: pl.chapters.len(),
                    quick_summary: report.format_quick_summary(idx),
                    full_report: report.format_full_report(idx),
                    ogm_chapters: report.format_ogm_chapters(idx),
                }
            })
            .collect();

        Ok(BdInfoResponseDto {
            disc_name: report.disc_title.clone(),
            disc_size_label: format_bytes(report.disc_size_bytes),
            playlists,
        })
    }

    pub fn start_hdmv_export(self: &Arc<Self>, req: HdmvExportReq) -> Result<(), String> {
        let (bdmv_dir, out_dir) = {
            let mut inner = self.inner.lock().map_err(|_| "锁异常")?;
            if inner.export_status.running {
                return Err("已有 HDMV 导出任务正在进行".to_string());
            }
            let disc = inner
                .collection
                .as_ref()
                .and_then(|c| c.discs.get(inner.active_disc_idx))
                .ok_or_else(|| "当前未打开原盘".to_string())?;
            let bdmv = disc
                .bdmv_dir
                .clone()
                .ok_or_else(|| "当前原盘不包含 BDMV 结构".to_string())?;
            let out_dir = self
                .shots_root
                .join(sanitize_filename(&disc.name))
                .join("HDMV_AllPages");
            let cancel = Arc::new(AtomicBool::new(false));
            inner.export_cancel = Some(cancel);
            inner.export_status = ExportStatusDto {
                running: true,
                done: 0,
                total: 0,
                message: "正在扫描 HDMV IGS 菜单轨道...".to_string(),
                error: None,
                exported_files: Vec::new(),
            };
            (bdmv, out_dir)
        };

        let only_clips = if req.clips.is_empty() {
            None
        } else {
            Some(req.clips.into_iter().collect::<HashSet<String>>())
        };
        let opts = ExportOptions {
            only_clips,
            export_overlay_only: req.overlay_only,
            hdr_tonemap: req.hdr_tonemap,
        };
        let cancel = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.export_cancel.clone());
        let st = Arc::clone(self);

        thread::spawn(move || {
            let res = export_hdmv_menus_with_opts(&bdmv_dir, &out_dir, &opts, cancel, |p| {
                if let Ok(mut inner) = st.inner.lock() {
                    inner.export_status.done = p.current;
                    inner.export_status.total = p.total;
                    inner.export_status.message = p.message;
                }
            });
            if let Ok(mut inner) = st.inner.lock() {
                inner.export_status.running = false;
                inner.export_cancel = None;
                match res {
                    Ok(pages) => {
                        let names: Vec<String> = pages
                            .iter()
                            .filter_map(|p| {
                                p.file_path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .map(|s| format!("HDMV_AllPages/{s}"))
                            })
                            .collect();
                        let count = names.len();
                        inner.export_status.message = format!("已完成：共导出 {count} 页 HDMV 菜单");
                        inner.export_status.exported_files = names;
                        Self::set_toast_locked(
                            &mut inner,
                            format!("离线导出完成：{count} 页 HDMV 菜单已加入画廊"),
                            false,
                        );
                    }
                    Err(e) => {
                        inner.export_status.error = Some(e.clone());
                        inner.export_status.message = "导出失败".to_string();
                        Self::set_toast_locked(&mut inner, format!("导出失败: {e}"), true);
                    }
                }
            }
        });
        Ok(())
    }

    pub fn playback_snapshot(&self) -> PlaybackSnapshot {
        self.worker
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|w| w.snapshot()))
            .unwrap_or_default()
    }

    fn build_hdr_dto(cfg: &AppConfig) -> HdrStateDto {
        let sig = crate::d3d11_spu_fix::current_hdr_kind();
        HdrStateDto {
            algo: cfg.hdr_tonemap_algo,
            target_nits: cfg.hdr_target_nits,
            source_peak: cfg.hdr_source_peak,
            spu_tonemap: cfg.hdr_spu_tonemap,
            snapshot_tonemap: cfg.hdr_snapshot_tonemap,
            signal_label: sig.label().to_string(),
            signal_short: sig.short_label().to_string(),
            is_hdr: sig.is_hdr(),
            ffmpeg_libplacebo: ffmpeg_has_libplacebo(),
        }
    }

    fn disc_to_dto(index: usize, d: &DiscInfo) -> DiscSummaryDto {
        let (video_codec, main_duration_secs, total_size_label, region_label, igs_clips) =
            if let Some(ref m) = d.bdmv_meta {
                (
                    m.video_codec.clone(),
                    m.main_duration_secs.max(0.0).round() as u64,
                    format_bytes(m.total_stream_bytes),
                    m.region_lock.summary_label(),
                    m.igs_streams
                        .iter()
                        .map(|s| IgsClipDto {
                            clip_id: s.clip_id.clone(),
                            size_label: format_bytes(s.file_size),
                            is_in_mux: s.is_in_mux,
                        })
                        .collect(),
                )
            } else {
                (String::new(), 0u64, String::new(), None, Vec::new())
            };
        DiscSummaryDto {
            index,
            name: d.name.clone(),
            short_label: d.short_label.clone(),
            badge: d.kind.badge_label().to_string(),
            is_uhd: d.is_uhd,
            root_path: d.root_path.to_string_lossy().to_string(),
            has_bdmv: d.bdmv_dir.is_some()
                || matches!(d.kind, DiscKind::BlurayHdmv | DiscKind::BlurayBdj),
            video_codec,
            main_duration_secs,
            total_size_label,
            region_label,
            igs_clips,
        }
    }

    pub fn get_state(&self) -> WebStateDto {
        let pb = self.playback_snapshot();
        let shots_count = self.list_shots().len();
        let inner = self.inner.lock().unwrap();
        let (collection_name, discs) = match inner.collection {
            Some(ref col) => (
                Some(col.collection_name.clone()),
                col.discs
                    .iter()
                    .enumerate()
                    .map(|(i, d)| Self::disc_to_dto(i, d))
                    .collect(),
            ),
            None => (None, Vec::new()),
        };

        WebStateDto {
            platform: if cfg!(windows) { "windows" } else { "linux" },
            engine_ready: inner.engine_ready,
            engine_version: inner.engine_version.clone(),
            engine_error: inner.engine_error.clone(),
            bdj_ready: inner.bdj_ready,
            active_region: inner.active_region.clone(),
            menu_language: inner.cfg.menu_language.clone(),
            skip_intro_active: inner.skip_intro_active,
            collection_name,
            active_disc_idx: inner.active_disc_idx,
            discs,
            playback: pb,
            hdr: Self::build_hdr_dto(&inner.cfg),
            export: inner.export_status.clone(),
            shots_count,
            toast: inner.toast.clone(),
        }
    }
}
