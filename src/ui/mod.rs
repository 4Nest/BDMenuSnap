//! 主应用状态机、异步事件分发、Airspace 安全模态协调与原生弹出菜单控制。

pub mod bottom_bar;
pub mod overlays;
pub mod side_panel;
pub mod stage;
pub mod top_bar;

use crate::bdinfo::{self, BdInfoReport};
use crate::config::{
    load_config, normalize_path, save_config, AppConfig, CaptureMode, HdrToneMapAlgo, ShotNaming,
    ThemeMode,
};
use crate::disc::{format_bytes, resolve_disc_collection, sanitize_filename, DiscCollection, DiscInfo};
use crate::hdr_tonemap::HdrToneMapParams;
use crate::hdmv::{self, ExportOptions, ExportProgress, IgsClipSummary};
use crate::icons::load_brand_logo_color_image;
use crate::image_host::{self, ImageHostConfig, UploadedImage};
use crate::png_opt::PngOptWorker;
use crate::popup_menu::{cursor_screen_pos, show_styled_popup, MenuAnchor, MenuEntry};
use crate::theme::{apply_theme, install_fonts, Palette};
use crate::tooltip::FloatingTooltip;
use crate::vlc::{
    EngineOptions, PlaybackSnapshot, VlcCmd, VlcEvent, VlcWorker, NAV_ACTIVATE, NAV_DOWN,
    NAV_LEFT, NAV_POPUP, NAV_RIGHT, NAV_UP,
};
use crate::win32_host::{move_to_recycle_bin, ForwardedKey, VideoHost};
use arboard::{Clipboard, ImageData};
use chrono::Local;
use eframe::egui::{self, TextureHandle};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;

pub fn open_in_explorer(path: &Path) {
    let norm = normalize_path(path);
    if norm.is_file() {
        let _ = Command::new("explorer")
            .arg(format!("/select,{}", norm.display()))
            .spawn();
    } else if norm.is_dir() {
        let _ = Command::new("explorer").arg(&norm).spawn();
    }
}

pub fn open_default_viewer(path: &Path) {
    let norm = normalize_path(path);
    let _ = Command::new("cmd")
        .args(["/C", "start", "", &norm.to_string_lossy()])
        .spawn();
}

pub fn copy_image_file_async(path: PathBuf) {
    std::thread::spawn(move || {
        if let Ok(img) = image::open(&path) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            if let Ok(mut cb) = Clipboard::new() {
                let _ = cb.set_image(ImageData {
                    width: w as usize,
                    height: h as usize,
                    bytes: Cow::Owned(rgba.into_raw()),
                });
            }
        }
    });
}

pub fn fmt_ms(ms: i64) -> String {
    let sec = (ms.max(0) / 1000) as u64;
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let s = sec % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn fmt_secs(secs: f64) -> String {
    fmt_ms((secs.max(0.0) * 1000.0) as i64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideTab {
    Gallery,
    Disc,
    BdInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Disc,
    Hdr,
    ImageHost,
    Engine,
    Shortcuts,
}

pub enum NativeCapMsg {
    Ready {
        dest: PathBuf,
        copy_cb: bool,
        frame: crate::d3d11_spu_fix::NativeCapturedFrame,
    },
    Fallback {
        dest: PathBuf,
        copy_cb: bool,
        video_size: (u32, u32),
    },
}

pub enum UploadMsg {
    Single {
        path: PathBuf,
        result: Result<UploadedImage, String>,
    },
    BatchDone {
        results: Vec<(PathBuf, Result<UploadedImage, String>)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    Settings,
    Lightbox(usize),
    CommandPalette,
    Shortcuts,
    BdInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BdInfoModalTab {
    Streams,
    Chapters,
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BdInfoReportKind {
    QuickSummary,
    FullReport,
    OgmChapters,
}

pub struct GalleryShot {
    pub path: PathBuf,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub file_bytes: u64,
    pub time_label: String,
    pub texture: TextureHandle,
}

pub enum ExportMsg {
    Progress(ExportProgress),
    Done(Vec<hdmv::ExportedPage>, PathBuf),
    Err(String),
}

pub struct ExportTask {
    pub rx: Receiver<ExportMsg>,
    pub cancel: Arc<AtomicBool>,
    pub current: usize,
    pub total: usize,
    pub message: String,
}

pub struct IntroSkipState {
    pub active: bool,
    pub started_at: Instant,
    pub last_step_at: Instant,
    pub pre_muted: bool,
    pub seg_title: i32,
    pub seg_length_ms: i64,
    pub seg_peak_time_ms: i64,
    pub seg_seek_tried: bool,
    pub seg_changes: u32,
}

impl Default for IntroSkipState {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            active: false,
            started_at: now,
            last_step_at: now,
            pre_muted: false,
            seg_title: -1,
            seg_length_ms: 0,
            seg_peak_time_ms: 0,
            seg_seek_tried: false,
            seg_changes: 0,
        }
    }
}

pub struct DiscSnapApp {
    pub cfg: AppConfig,
    pub palette: Palette,
    pub worker: Option<VlcWorker>,
    pub engine_version: String,
    pub engine_dir: Option<PathBuf>,
    pub bdj_ready: bool,
    pub init_err: Option<String>,
    pub host: Option<VideoHost>,
    pub floating_tip: Option<FloatingTooltip>,
    /// 当前引擎实际生效的蓝光区域码（自动匹配锁区盘时可临时偏离用户默认 cfg.bluray_region）
    pub active_region: String,

    // 原盘与合集状态
    pub collection: Option<DiscCollection>,
    pub active_disc_idx: usize,
    pub active_disc_key: String,
    pub igs_summary: Vec<IgsClipSummary>,
    pub igs_selected: HashSet<String>,
    pub initial_open: Option<PathBuf>,
    pub disc_opened_at: Option<Instant>,
    pub auto_skip_armed: bool,
    pub last_bdj_mouse_hint: Option<Instant>,

    // 播放状态
    pub snap: PlaybackSnapshot,
    pub dragging_pos: Option<f32>,
    pub local_rate: f32,
    pub intro_skip: IntroSkipState,
    pub fullscreen: bool,
    pub brand_logo: Option<TextureHandle>,

    // 侧栏与画廊
    pub side_tab: SideTab,
    pub gallery: Vec<GalleryShot>,
    pub uploaded_shots: HashMap<PathBuf, UploadedImage>,
    pub uploading_shots: HashSet<PathBuf>,
    pub batch_uploading: bool,
    upload_tx: Sender<UploadMsg>,
    upload_rx: Receiver<UploadMsg>,
    pub slowpics_verify_rx: Option<Receiver<Result<bool, String>>>,
    pub slowpics_verify_status: Option<(bool, String)>,
    native_cap_tx: Sender<NativeCapMsg>,
    native_cap_rx: Receiver<NativeCapMsg>,
    png_opt_worker: PngOptWorker,
    pending_auto_upload: HashSet<PathBuf>,

    // BDInfo 异步扫描与视图状态
    pub bdinfo_report: Option<BdInfoReport>,
    pub bdinfo_rx: Option<Receiver<(String, Result<BdInfoReport, String>)>>,
    pub bdinfo_loading: bool,
    pub bdinfo_err: Option<String>,
    pub bdinfo_selected_pl: usize,
    pub bdinfo_show_chapters: bool,
    pub bdinfo_hide_short: bool,
    pub bdinfo_modal_tab: BdInfoModalTab,
    pub bdinfo_report_kind: BdInfoReportKind,

    // Airspace 安全模态层
    pub modal: ActiveModal,
    pub settings_tab: SettingsTab,
    pub draft_cfg: Option<AppConfig>,
    pub cmd_query: String,
    pub cmd_selected: usize,
    pub cmd_focus_once: bool,
    pub lightbox_cache: Option<(PathBuf, TextureHandle, [usize; 2])>,
    pub lightbox_zoom: f32,

    // 提示与导出任务
    pub toast: Option<(String, bool, Instant)>,
    pub export_task: Option<ExportTask>,
    egui_ctx: egui::Context,
    last_window_size: [f32; 2],
    last_size_save: Instant,
}

impl DiscSnapApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_open: Option<PathBuf>) -> Self {
        install_fonts(&cc.egui_ctx);
        let cfg = load_config();
        Self::sync_hdr_params_to_gpu(&cfg);
        let palette = Palette::for_mode(cfg.theme_mode);
        apply_theme(&cc.egui_ctx, cfg.theme_mode);

        let brand_logo = load_brand_logo_color_image().map(|img| {
            cc.egui_ctx
                .load_texture("bdms_brand_logo", img, egui::TextureOptions::LINEAR)
        });

        let egui_ctx = cc.egui_ctx.clone();
        let wake_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            egui_ctx.request_repaint();
        });

        let mut host = None;
        let mut floating_tip = None;
        let mut video_hwnd: isize = 0;
        if let Ok(wh) = cc.window_handle() {
            if let RawWindowHandle::Win32(h) = wh.as_raw() {
                let parent = h.hwnd.get() as HWND;
                floating_tip = FloatingTooltip::create(parent);
                if let Ok(vh) = VideoHost::create(
                    parent,
                    cfg.theme_mode == ThemeMode::Dark,
                    Arc::clone(&wake_cb),
                ) {
                    vh.set_suppress_hover(cfg.disable_menu_mouse_hover);
                    video_hwnd = vh.video_hwnd as isize;
                    host = Some(vh);
                }
            }
        }

        let active_region = cfg.bluray_region.clone();
        let opts = Self::engine_options_with_region(&cfg, &active_region);
        let worker = Some(VlcWorker::spawn(video_hwnd, opts, wake_cb));
        let last_window_size = cfg.window_size;
        let (upload_tx, upload_rx) = mpsc::channel();
        let (native_cap_tx, native_cap_rx) = mpsc::channel();
        let opt_wake = cc.egui_ctx.clone();
        let png_opt_worker = PngOptWorker::spawn(move || opt_wake.request_repaint());

        Self {
            cfg,
            palette,
            worker,
            engine_version: "初始化中...".to_string(),
            engine_dir: None,
            bdj_ready: false,
            init_err: None,
            host,
            floating_tip,
            active_region,
            collection: None,
            active_disc_idx: 0,
            active_disc_key: String::new(),
            igs_summary: Vec::new(),
            igs_selected: HashSet::new(),
            initial_open,
            disc_opened_at: None,
            auto_skip_armed: false,
            last_bdj_mouse_hint: None,
            snap: PlaybackSnapshot::default(),
            dragging_pos: None,
            local_rate: 1.0,
            intro_skip: IntroSkipState::default(),
            fullscreen: false,
            brand_logo,
            side_tab: SideTab::Gallery,
            gallery: Vec::new(),
            uploaded_shots: HashMap::new(),
            uploading_shots: HashSet::new(),
            batch_uploading: false,
            upload_tx,
            upload_rx,
            slowpics_verify_rx: None,
            slowpics_verify_status: None,
            native_cap_tx,
            native_cap_rx,
            png_opt_worker,
            pending_auto_upload: HashSet::new(),
            bdinfo_report: None,
            bdinfo_rx: None,
            bdinfo_loading: false,
            bdinfo_err: None,
            bdinfo_selected_pl: 0,
            bdinfo_show_chapters: false,
            bdinfo_hide_short: false,
            bdinfo_modal_tab: BdInfoModalTab::Streams,
            bdinfo_report_kind: BdInfoReportKind::QuickSummary,
            modal: ActiveModal::None,
            settings_tab: SettingsTab::General,
            draft_cfg: None,
            cmd_query: String::new(),
            cmd_selected: 0,
            cmd_focus_once: false,
            lightbox_cache: None,
            lightbox_zoom: 1.0,
            toast: None,
            export_task: None,
            egui_ctx: cc.egui_ctx.clone(),
            last_window_size,
            last_size_save: Instant::now(),
        }
    }

    pub fn sync_hdr_params_to_gpu(cfg: &AppConfig) {
        crate::d3d11_spu_fix::set_hdr_tonemap_params(HdrToneMapParams {
            algo: cfg.hdr_tonemap_algo,
            target_nits: cfg.hdr_target_nits as f32,
            source_peak: cfg.hdr_source_peak as f32,
        });
        crate::d3d11_spu_fix::set_hdr_spu_tonemap(cfg.hdr_spu_tonemap);
    }

    pub fn copy_text_to_clipboard(&mut self, text: String, toast_msg: &str) {
        match Clipboard::new().and_then(|mut cb| cb.set_text(text)) {
            Ok(()) => self.set_toast(toast_msg, false, 2),
            Err(_) => self.set_toast("写入剪贴板失败", true, 2),
        }
    }

    pub fn engine_options_with_region(cfg: &AppConfig, region: &str) -> EngineOptions {
        EngineOptions {
            custom_vlc: (!cfg.custom_vlc.is_empty()).then(|| cfg.custom_vlc.clone()),
            custom_java: (!cfg.custom_java.is_empty()).then(|| cfg.custom_java.clone()),
            bluray_region: region.to_string(),
            menu_language: cfg.menu_language.clone(),
            hw_decode: cfg.hw_decode,
            disc_caching_ms: cfg.disc_caching_ms,
            hdr_output_mode: cfg.hdr_output_mode,
            headless_audio_dummy: false,
        }
    }

    pub fn active_disc(&self) -> Option<&DiscInfo> {
        self.collection
            .as_ref()
            .and_then(|c| c.discs.get(self.active_disc_idx))
    }

    pub fn disc_count(&self) -> usize {
        self.collection.as_ref().map(|c| c.discs.len()).unwrap_or(0)
    }

    pub fn send_cmd(&self, cmd: VlcCmd) {
        if let Some(ref w) = self.worker {
            w.send(cmd);
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, warn: bool, secs: u64) {
        self.toast = Some((msg.into(), warn, Instant::now() + Duration::from_secs(secs)));
    }

    pub fn current_shot_dir(&self) -> PathBuf {
        let sub = self
            .active_disc()
            .map(|d| sanitize_filename(&d.name))
            .unwrap_or_else(|| "Shots".to_string());
        PathBuf::from(&self.cfg.shots_dir).join(sub)
    }

    pub fn open_modal(&mut self, modal: ActiveModal) {
        if modal == ActiveModal::Settings {
            self.draft_cfg = Some(self.cfg.clone());
            self.slowpics_verify_status = None;
        } else if modal == ActiveModal::CommandPalette {
            self.cmd_query.clear();
            self.cmd_selected = 0;
            self.cmd_focus_once = true;
        } else if matches!(modal, ActiveModal::Lightbox(_)) {
            self.lightbox_zoom = 1.0;
        }
        self.modal = modal;
        if let Some(ref mut h) = self.host {
            h.set_modal_occluded(modal != ActiveModal::None);
        }
    }

    pub fn close_modal(&mut self) {
        self.modal = ActiveModal::None;
        // 立即释放灯箱 4K 无损原图纹理（单张可达 33~66MB 显存与内存），杜绝关闭灯箱后常驻泄漏
        self.lightbox_cache = None;
        if self.draft_cfg.take().is_some() {
            // 若用户取消了设置弹窗，将实时预览过的 GPU HDR 参数回滚至当前生效配置
            Self::sync_hdr_params_to_gpu(&self.cfg);
        }
        if let Some(ref mut h) = self.host {
            h.set_modal_occluded(false);
        }
    }

    pub fn set_theme(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        self.cfg.theme_mode = mode;
        self.palette = Palette::for_mode(mode);
        apply_theme(ctx, mode);
        if let Some(ref h) = self.host {
            h.set_theme(mode == ThemeMode::Dark);
        }
        save_config(&self.cfg);
    }

    pub fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    pub fn open_path(&mut self, path: &Path, force_iso_dvd: Option<bool>) {
        let Some(col) = resolve_disc_collection(path, force_iso_dvd) else {
            self.set_toast(
                "未识别为有效原盘（支持 BDMV / VIDEO_TS / ISO / 多盘合集目录）",
                true,
                4,
            );
            return;
        };
        if self.init_err.is_some() {
            self.set_toast("VLC 引擎未就绪，请检查设置中的引擎路径", true, 4);
            return;
        }

        if let Some(parent) = col.source_path.parent() {
            self.cfg.last_dir = normalize_path(parent).to_string_lossy().to_string();
        }
        let first = &col.discs[0];
        self.cfg.push_recent(
            &col.source_path,
            col.collection_name.clone(),
            first.kind.badge_label().to_string(),
            col.discs.iter().any(|d| d.is_uhd),
            col.discs.len(),
        );
        save_config(&self.cfg);

        self.collection = Some(col);
        self.activate_disc_index(0);
    }

    pub fn activate_disc_index(&mut self, idx: usize) {
        let Some(info) = self
            .collection
            .as_ref()
            .and_then(|c| c.discs.get(idx))
            .cloned()
        else {
            return;
        };

        self.active_disc_idx = idx;
        self.active_disc_key = info.root_path.to_string_lossy().to_string();
        self.stop_skip_intro(false);
        self.local_rate = 1.0;
        self.dragging_pos = None;
        self.disc_opened_at = Some(Instant::now());
        self.auto_skip_armed = self.cfg.auto_skip_intro
            && !matches!(info.kind, crate::disc::DiscKind::VideoFile);
        self.last_bdj_mouse_hint = None;
        self.gallery.clear();
        self.uploaded_shots.clear();
        self.lightbox_cache = None;

        // 快速索引该盘的 HDMV IGS 清单（毫秒级）
        self.igs_summary = info
            .bdmv_dir
            .as_ref()
            .map(|b| hdmv::scan_hdmv_igs_summary(b))
            .unwrap_or_default();
        self.igs_selected.clear();

        // 后台异步扫描完整 BDInfo 规格（零主线程阻塞）
        self.bdinfo_report = None;
        self.bdinfo_rx = None;
        self.bdinfo_err = None;
        self.bdinfo_selected_pl = 0;
        self.bdinfo_show_chapters = false;
        if let Some(ref bdmv_dir) = info.bdmv_dir {
            let bdmv_clone = bdmv_dir.clone();
            let disc_key = self.active_disc_key.clone();
            let disc_name = info.name.clone();
            let region_hint = info
                .bdmv_meta
                .as_ref()
                .and_then(|m| m.region_lock.summary_label())
                .unwrap_or_default();
            let (tx, rx) = mpsc::channel();
            self.bdinfo_rx = Some(rx);
            self.bdinfo_loading = true;
            std::thread::spawn(move || {
                let res = bdinfo::scan_bdmv(&bdmv_clone, &disc_name, &region_hint);
                let _ = tx.send((disc_key, res));
            });
        } else {
            self.bdinfo_loading = false;
        }

        // 静态锁区自动匹配：在不污染用户默认区域码的前提下，为锁区德/意/欧/美原盘自动以兼容区域加载
        let lock_opt = info.bdmv_meta.as_ref().map(|m| &m.region_lock);
        let mut auto_switched_to: Option<String> = None;
        let mut region_conflict_hint: Option<String> = None;

        if self.cfg.auto_match_region {
            let desired = match lock_opt {
                Some(lock) if lock.is_locked() => {
                    if lock.allows_region(&self.cfg.bluray_region) {
                        self.cfg.bluray_region.clone()
                    } else if let Some(pref) = lock.preferred_region() {
                        pref.to_string()
                    } else {
                        self.active_region.clone()
                    }
                }
                _ => self.cfg.bluray_region.clone(),
            };
            if desired != self.active_region {
                self.active_region = desired.clone();
                if lock_opt.map(|l| l.is_locked()).unwrap_or(false) {
                    auto_switched_to = Some(desired);
                }
                let opts = Self::engine_options_with_region(&self.cfg, &self.active_region);
                self.send_cmd(VlcCmd::ReloadEngine {
                    opts,
                    reopen_mrl: Some(info.mrl.clone()),
                    volume: self.cfg.volume,
                    muted: self.cfg.muted,
                });
            } else {
                self.send_cmd(VlcCmd::OpenMrl {
                    mrl: info.mrl.clone(),
                    volume: self.cfg.volume,
                    muted: self.cfg.muted,
                });
            }
        } else {
            if let Some(lock) = lock_opt {
                if lock.is_locked() && !lock.allows_region(&self.active_region) {
                    region_conflict_hint = Some(lock.allowed_regions_text());
                }
            }
            self.send_cmd(VlcCmd::OpenMrl {
                mrl: info.mrl.clone(),
                volume: self.cfg.volume,
                muted: self.cfg.muted,
            });
        }

        // 异步回填该盘已有历史截图缩略图
        let shot_dir = self.current_shot_dir();
        if shot_dir.is_dir() {
            if let Some(ref w) = self.worker {
                w.load_existing_shots(self.active_disc_key.clone(), shot_dir);
            }
        }

        if let Some(ref mut h) = self.host {
            h.set_disc_active(true);
            h.set_modal_occluded(self.modal != ActiveModal::None);
        }

        let badge = if info.is_uhd {
            format!("{} · UHD", info.kind.badge_label())
        } else {
            info.kind.badge_label().to_string()
        };
        let multi_hint = if self.disc_count() > 1 {
            format!(" · 合集 {}/{}", idx + 1, self.disc_count())
        } else {
            String::new()
        };
        if let Some(reg) = auto_switched_to {
            self.set_toast(
                format!("检测到锁区原盘，已自动匹配 {reg} 区加载 [{badge}] {}{multi_hint}", info.name),
                false,
                4,
            );
        } else if let Some(allowed) = region_conflict_hint {
            self.set_toast(
                format!(
                    "该盘限制 {allowed} 区（当前 {} 区），可点底栏区域码一键切换",
                    self.active_region
                ),
                true,
                5,
            );
        } else {
            self.set_toast(format!("已加载 [{badge}] {}{multi_hint}", info.name), false, 3);
        }
    }

    pub fn close_disc(&mut self) {
        self.stop_skip_intro(false);
        self.send_cmd(VlcCmd::Stop);
        self.collection = None;
        self.active_disc_idx = 0;
        self.active_disc_key.clear();
        self.igs_summary.clear();
        self.igs_selected.clear();
        self.bdinfo_report = None;
        self.bdinfo_rx = None;
        self.bdinfo_loading = false;
        self.bdinfo_err = None;
        self.bdinfo_selected_pl = 0;
        self.gallery.clear();
        self.uploaded_shots.clear();
        self.lightbox_cache = None;
        self.disc_opened_at = None;
        self.auto_skip_armed = false;
        self.last_bdj_mouse_hint = None;
        self.snap = PlaybackSnapshot::default();
        if let Some(ref mut h) = self.host {
            h.set_disc_active(false);
        }
        crate::vlc::trim_process_memory();
        self.set_toast("已卸载当前原盘", false, 2);
    }

    pub fn is_intro_skipping(&self) -> bool {
        self.intro_skip.active
    }

    pub fn toggle_skip_intro(&mut self) {
        if self.intro_skip.active {
            self.stop_skip_intro(true);
        } else {
            self.start_skip_intro(false);
        }
    }

    pub fn start_skip_intro(&mut self, auto_mode: bool) {
        if self.active_disc().is_none() || self.intro_skip.active {
            return;
        }
        let cur_title = self.snap.cur_title;
        let len = self.snap.length_ms;
        let t = self.snap.time_ms;
        let is_menu_title = self
            .snap
            .titles
            .iter()
            .any(|x| x.index == cur_title && x.is_menu);

        if is_menu_title || (len > 0 && len < 2000) {
            if !auto_mode {
                self.set_toast("当前已在菜单页", false, 2);
            }
            return;
        }
        if len > 480_000 {
            if !auto_mode {
                self.set_toast("当前为正片或长循环画面，可按 M 跳转主菜单", false, 3);
            }
            return;
        }

        let now = Instant::now();
        self.intro_skip = IntroSkipState {
            active: true,
            started_at: now,
            last_step_at: now,
            pre_muted: self.cfg.muted,
            seg_title: cur_title,
            seg_length_ms: len,
            seg_peak_time_ms: t,
            seg_seek_tried: false,
            seg_changes: 0,
        };

        // 临时静音防 8× 快进爆音，并在无 Seek UO 屏蔽时优先一步瞬跳至片头末帧
        self.send_cmd(VlcCmd::SetMute(true));
        self.local_rate = 8.0;
        self.send_cmd(VlcCmd::SetRate(8.0));
        if (2_500..=300_000).contains(&len) && t + 1_200 < len {
            self.send_cmd(VlcCmd::SetTimeMs((len - 450).max(0)));
            self.intro_skip.seg_seek_tried = true;
        }
        if !auto_mode {
            self.set_toast("正在极速跳过片头（再按 N 或操作方向键可随时停止）", false, 3);
        } else {
            self.set_toast("已自动静音加速跳过片头...", false, 3);
        }
    }

    pub fn stop_skip_intro(&mut self, notify: bool) {
        if !self.intro_skip.active {
            return;
        }
        let pre_muted = self.intro_skip.pre_muted;
        self.intro_skip.active = false;
        self.local_rate = 1.0;
        self.send_cmd(VlcCmd::SetRate(1.0));
        self.send_cmd(VlcCmd::SetMute(pre_muted));
        if notify {
            self.set_toast("已停止跳过片头，恢复正常播放", false, 2);
        }
    }

    fn tick_intro_skip(&mut self) {
        // 1. 若用户开启了「自动跳过片头」，开盘稳定起播且处于短片头（2.5s..5min）时自动触发一次
        if self.auto_skip_armed && !self.intro_skip.active {
            if let Some(opened) = self.disc_opened_at {
                let elapsed = opened.elapsed();
                if elapsed > Duration::from_secs(12) {
                    self.auto_skip_armed = false;
                } else if elapsed >= Duration::from_millis(900) && self.snap.playing {
                    let len = self.snap.length_ms;
                    let is_menu = self
                        .snap
                        .titles
                        .iter()
                        .any(|x| x.index == self.snap.cur_title && x.is_menu);
                    if is_menu || (len > 0 && len < 2000) || len > 480_000 {
                        self.auto_skip_armed = false;
                    } else if (2_500..=300_000).contains(&len) {
                        self.auto_skip_armed = false;
                        self.start_skip_intro(true);
                    }
                }
            }
        }

        if !self.intro_skip.active {
            return;
        }

        let cur_title = self.snap.cur_title;
        let len = self.snap.length_ms;
        let t = self.snap.time_ms;
        let elapsed = self.intro_skip.started_at.elapsed();
        let is_menu_title = self
            .snap
            .titles
            .iter()
            .any(|x| x.index == cur_title && x.is_menu);

        // 安全超时兜底（28s），绝不无限锁死在静音 8×
        if elapsed > Duration::from_secs(28) {
            self.stop_skip_intro(false);
            self.set_toast("跳过片头超时，已恢复正常播放", false, 2);
            return;
        }

        // 刹停条件 A：进入经典 HDMV / 静态菜单态
        if elapsed >= Duration::from_millis(450)
            && (is_menu_title
                || (len > 0 && len < 2_000)
                || (len == 0 && self.intro_skip.seg_changes > 0 && elapsed > Duration::from_millis(1200)))
        {
            self.stop_skip_intro(false);
            self.set_toast("已跳过片头并到达主菜单", false, 3);
            return;
        }

        // 刹停条件 B：切入长正片或超长菜单循环背景（> 8 分钟）
        if elapsed >= Duration::from_millis(600) && len > 480_000 {
            self.stop_skip_intro(false);
            self.set_toast("已跳过片头并恢复正常速度", false, 3);
            return;
        }

        // 检测是否切换了新片段（连续跳过 FBI 警告 -> 工作室 Logo -> 预告片）
        let seg_changed = cur_title != self.intro_skip.seg_title
            || (len - self.intro_skip.seg_length_ms).abs() > 1_500;
        if seg_changed {
            self.intro_skip.seg_changes += 1;
            self.intro_skip.seg_title = cur_title;
            self.intro_skip.seg_length_ms = len;
            self.intro_skip.seg_peak_time_ms = t;
            self.intro_skip.seg_seek_tried = false;
            self.intro_skip.last_step_at = Instant::now();
            // 切 MPLS 时 libbluray 可能将倍速重置回 1×，重新维持 8× 与静音
            self.local_rate = 8.0;
            self.send_cmd(VlcCmd::SetMute(true));
            self.send_cmd(VlcCmd::SetRate(8.0));
            return;
        }

        // 刹停条件 C：同段无缝回卷循环侦测（BD-J 主菜单动态背景播完一圈回 0 秒，100% 确认已到主菜单！）
        if len >= 10_000
            && self.intro_skip.seg_peak_time_ms >= 5_000
            && t + 3_000 < self.intro_skip.seg_peak_time_ms
            && t < 3_500
        {
            self.stop_skip_intro(false);
            self.set_toast("检测到主菜单循环背景，已恢复正常播放", false, 3);
            return;
        }
        if t > self.intro_skip.seg_peak_time_ms {
            self.intro_skip.seg_peak_time_ms = t;
        }

        // 进入新短片头 250ms 后尝试一步瞬跳末帧（若被 UO Mask 屏蔽则静默由 8× 冲刺完成）
        if !self.intro_skip.seg_seek_tried
            && self.intro_skip.last_step_at.elapsed() >= Duration::from_millis(250)
            && (2_500..=300_000).contains(&len)
            && t + 1_200 < len
        {
            self.intro_skip.seg_seek_tried = true;
            self.send_cmd(VlcCmd::SetTimeMs((len - 450).max(0)));
        }
    }

    pub fn reload_engine_with_cfg(&mut self, new_cfg: AppConfig, ctx: &egui::Context) {
        let region_changed = new_cfg.bluray_region != self.cfg.bluray_region
            || new_cfg.bluray_region != self.active_region;
        let need_engine_restart = region_changed
            || new_cfg.menu_language != self.cfg.menu_language
            || new_cfg.hw_decode != self.cfg.hw_decode
            || new_cfg.disc_caching_ms != self.cfg.disc_caching_ms
            || new_cfg.hdr_output_mode != self.cfg.hdr_output_mode
            || new_cfg.custom_vlc != self.cfg.custom_vlc
            || new_cfg.custom_java != self.cfg.custom_java;

        let slowpics_changed = new_cfg.slowpics_cookie != self.cfg.slowpics_cookie
            || new_cfg.slowpics_browser_id != self.cfg.slowpics_browser_id;
        let theme_changed = new_cfg.theme_mode != self.cfg.theme_mode;
        self.cfg = new_cfg;
        self.cfg.sanitize();
        if slowpics_changed {
            image_host::invalidate_slowpics_session();
        }
        self.active_region = self.cfg.bluray_region.clone();
        Self::sync_hdr_params_to_gpu(&self.cfg);
        save_config(&self.cfg);

        if theme_changed {
            self.palette = Palette::for_mode(self.cfg.theme_mode);
            apply_theme(ctx, self.cfg.theme_mode);
            if let Some(ref h) = self.host {
                h.set_theme(self.cfg.theme_mode == ThemeMode::Dark);
            }
        }
        if let Some(ref h) = self.host {
            h.set_suppress_hover(self.cfg.disable_menu_mouse_hover);
        }

        if need_engine_restart {
            let opts = Self::engine_options_with_region(&self.cfg, &self.active_region);
            let reopen_mrl = self.active_disc().map(|d| d.mrl.clone());
            self.init_err = None;
            self.engine_version = "正在重启引擎...".to_string();
            self.send_cmd(VlcCmd::ReloadEngine {
                opts,
                reopen_mrl,
                volume: self.cfg.volume,
                muted: self.cfg.muted,
            });
            self.set_toast("正在应用新引擎参数并重载...", false, 3);
        } else {
            self.set_toast("设置已保存", false, 2);
        }
    }

    fn is_likely_menu_state(&self) -> bool {
        if self.snap.length_ms < 2000 {
            return true;
        }
        if let Some(t) = self.snap.titles.iter().find(|t| t.index == self.snap.cur_title) {
            if t.is_menu {
                return true;
            }
        }
        // BD-J 原盘主菜单 / 预热引导页通常自带动态背景视频或循环 MPLS，libVLC 未必标 is_menu：
        // 若当前处于 BD-J 原盘且播放时长较短（< 8 分钟菜单/交互导览）或超出主片 1.3 倍（循环背景 MPLS），
        // 自动判定为菜单态以完整保留 Java 按钮叠加层。
        if let Some(disc) = self.active_disc() {
            if disc.kind == crate::disc::DiscKind::BlurayBdj {
                let cur_secs = self.snap.length_ms as f64 / 1000.0;
                let main_secs = disc
                    .bdmv_meta
                    .as_ref()
                    .map(|m| m.main_duration_secs)
                    .unwrap_or(0.0);
                if cur_secs < 480.0 || (main_secs > 1800.0 && cur_secs > main_secs * 1.3) {
                    return true;
                }
            }
        }
        false
    }

    pub fn request_snapshot(&mut self, copy_cb: bool) {
        self.request_snapshot_mode(copy_cb, None);
    }

    pub fn request_snapshot_mode(&mut self, copy_cb: bool, force_composite: Option<bool>) {
        let Some(disc) = self.active_disc().cloned() else {
            return;
        };
        let safe = sanitize_filename(&disc.name);
        let filename = match self.cfg.shot_naming {
            ShotNaming::DiscTimestamp => {
                let ts = Local::now().format("%Y%m%d_%H%M%S_%3f");
                format!("{safe}_{ts}.png")
            }
            ShotNaming::DiscTitleTimecode => {
                let t = self.snap.cur_title.max(0);
                let c = self.snap.cur_chapter.max(0) + 1;
                let tc = fmt_ms(self.snap.time_ms).replace(':', "-");
                let ms_tail = Local::now().format("%3f");
                format!("{safe}_T{t:02}C{c:02}_{tc}_{ms_tail}.png")
            }
        };
        let dest = self.current_shot_dir().join(filename);

        let use_composite = match force_composite {
            Some(v) => v,
            None => match self.cfg.capture_mode {
                CaptureMode::Composite => true,
                CaptureMode::NativeVideo => false,
                CaptureMode::Smart => self.is_likely_menu_state(),
            },
        };

        if use_composite {
            // 优先通过 D3D11 GPU 离屏按片源原始分辨率渲染捕获完整合成画面（含视频 + 菜单/字幕图层 + 实时 HDR 映射），
            // 在后台线程执行避免任何 UI 阻塞；若非 D3D11 渲染器或超时，则平滑回退至窗口捕获或原生截图。
            let tx = self.native_cap_tx.clone();
            let ctx_wake = self.egui_ctx.clone();
            let video_size = self.snap.video_size;
            std::thread::spawn(move || {
                match crate::d3d11_spu_fix::capture_d3d11_native_rgba(
                    video_size,
                    Duration::from_millis(850),
                ) {
                    Ok(frame) => {
                        let _ = tx.send(NativeCapMsg::Ready {
                            dest,
                            copy_cb,
                            frame,
                        });
                    }
                    Err(_) => {
                        let _ = tx.send(NativeCapMsg::Fallback {
                            dest,
                            copy_cb,
                            video_size,
                        });
                    }
                }
                ctx_wake.request_repaint();
            });
            return;
        }

        self.send_cmd(VlcCmd::TakeSnapshot {
            dest,
            copy_clipboard: copy_cb,
            hdr_tonemap: self.cfg.hdr_snapshot_tonemap,
        });
    }

    pub fn verify_slowpics_async(&mut self, cfg: ImageHostConfig) {
        if self.slowpics_verify_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.slowpics_verify_rx = Some(rx);
        self.slowpics_verify_status = Some((false, "正在验证 Slow.pics 登录态...".to_string()));
        let wake = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let res = image_host::verify_slowpics_login(&cfg);
            let _ = tx.send(res);
            wake.request_repaint();
        });
    }

    pub fn upload_shot(&mut self, path: PathBuf, force_reupload: bool) {
        if !force_reupload {
            if let Some(existing) = self.uploaded_shots.get(&path).cloned() {
                let text = existing.format_with(self.cfg.image_host_link_format);
                let msg = format!(
                    "已复制图床链接 ({})",
                    self.cfg.image_host_link_format.label()
                );
                self.copy_text_to_clipboard(text, &msg);
                return;
            }
        }
        if self.uploading_shots.contains(&path) {
            return;
        }
        self.uploading_shots.insert(path.clone());
        let host_cfg = ImageHostConfig::from_app(&self.cfg);
        let provider_lbl = host_cfg.provider.label();
        self.set_toast(format!("正在上传至 {provider_lbl}..."), false, 15);
        let tx = self.upload_tx.clone();
        let wake = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let result = image_host::upload_image_file(&path, &host_cfg);
            let _ = tx.send(UploadMsg::Single { path, result });
            wake.request_repaint();
        });
    }

    pub fn upload_all_shots(&mut self) {
        if self.batch_uploading || self.gallery.is_empty() {
            return;
        }
        // 按当前画廊顺序批量上传尚未上传的截图，全部完成后统一复制合并后的链接块
        let paths: Vec<PathBuf> = self.gallery.iter().map(|g| g.path.clone()).collect();
        let existing_map = self.uploaded_shots.clone();
        let pending: Vec<PathBuf> = paths
            .iter()
            .filter(|p| !existing_map.contains_key(*p))
            .cloned()
            .collect();

        if pending.is_empty() {
            let fmt = self.cfg.image_host_link_format;
            let mut seen_lines = HashSet::new();
            let lines: Vec<String> = paths
                .iter()
                .filter_map(|p| existing_map.get(p).map(|u| u.format_with(fmt)))
                .filter(|line| seen_lines.insert(line.clone()))
                .collect();
            if !lines.is_empty() {
                let msg = format!("已复制全部 {} 张图床链接 ({})", paths.len(), fmt.label());
                self.copy_text_to_clipboard(lines.join("\n"), &msg);
            }
            return;
        }

        self.batch_uploading = true;
        for p in &pending {
            self.uploading_shots.insert(p.clone());
        }
        let host_cfg = ImageHostConfig::from_app(&self.cfg);
        let disc_title = self
            .active_disc()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "BDMenuSnap".to_string());
        self.set_toast(
            format!(
                "正在批量上传 {} 张截图至 {}...",
                pending.len(),
                host_cfg.provider.label()
            ),
            false,
            60,
        );
        let tx = self.upload_tx.clone();
        let wake = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let results = if host_cfg.provider == crate::config::ImageHostProvider::SlowPics {
                // Slow.pics 批量打包为同一个无损 Collection 合集，避免触发频控且只生成 1 个合集链接
                match image_host::upload_slowpics_collection(&pending, &disc_title, &host_cfg) {
                    Ok(u) => pending.into_iter().map(|p| (p, Ok(u.clone()))).collect(),
                    Err(e) => pending.into_iter().map(|p| (p, Err(e.clone()))).collect(),
                }
            } else {
                let mut out = Vec::with_capacity(pending.len());
                for p in pending {
                    let res = image_host::upload_image_file(&p, &host_cfg);
                    out.push((p, res));
                }
                out
            };
            let _ = tx.send(UploadMsg::BatchDone { results });
            wake.request_repaint();
        });
    }

    pub fn open_from_clipboard_path(&mut self) {
        let Ok(mut cb) = Clipboard::new() else {
            self.set_toast("无法读取剪贴板", true, 2);
            return;
        };
        let Ok(text) = cb.get_text() else {
            self.set_toast("剪贴板中无文本路径", true, 2);
            return;
        };
        let cleaned = text.trim().trim_matches('"').trim_matches('\'');
        if cleaned.is_empty() {
            self.set_toast("剪贴板路径为空", true, 2);
            return;
        }
        let p = PathBuf::from(cleaned);
        if !p.exists() {
            self.set_toast(format!("路径不存在: {cleaned}"), true, 3);
            return;
        }
        self.open_path(&p, None);
    }

    pub fn push_gallery_texture(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        width: u32,
        height: u32,
        file_bytes: u64,
        thumb_w: u32,
        thumb_h: u32,
        thumb_rgba: Vec<u8>,
        time_label: String,
        prepend: bool,
    ) {
        if self.gallery.iter().any(|g| g.path == path) {
            return;
        }
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [thumb_w as usize, thumb_h as usize],
            &thumb_rgba,
        );
        let tex = ctx.load_texture(
            path.to_string_lossy().to_string(),
            color,
            egui::TextureOptions::LINEAR,
        );
        let title = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shot.png")
            .to_string();
        let shot = GalleryShot {
            path,
            title,
            width,
            height,
            file_bytes,
            time_label,
            texture: tex,
        };
        if prepend {
            self.gallery.insert(0, shot);
        } else {
            self.gallery.push(shot);
        }
        if self.gallery.len() > 40 {
            self.gallery.truncate(40);
        }
    }

    pub fn delete_gallery_shot(&mut self, idx: usize) {
        let Some(shot) = self.gallery.get(idx) else {
            return;
        };
        let path = shot.path.clone();
        match move_to_recycle_bin(&path) {
            Ok(()) => {
                self.gallery.remove(idx);
                if matches!(self.modal, ActiveModal::Lightbox(cur) if cur >= self.gallery.len()) {
                    if self.gallery.is_empty() {
                        self.close_modal();
                    } else {
                        self.modal = ActiveModal::Lightbox(self.gallery.len() - 1);
                    }
                }
                self.set_toast("已移入回收站", false, 2);
            }
            Err(e) => {
                self.set_toast(e, true, 3);
            }
        }
    }

    pub fn start_hdmv_export(&mut self, ctx: &egui::Context, only_clips: Option<HashSet<String>>) {
        if self.export_task.is_some() {
            return;
        }
        let Some(disc) = self.active_disc().cloned() else {
            return;
        };
        let Some(bdmv) = disc.bdmv_dir else {
            self.set_toast("当前原盘不包含可离线解析的 BDMV 结构", true, 3);
            return;
        };
        let out_dir = self.current_shot_dir().join("HDMV_AllPages");
        let opts = ExportOptions {
            only_clips,
            export_overlay_only: self.cfg.hdmv_export_overlay_only,
            hdr_tonemap: self.cfg.hdmv_hdr_tonemap,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let total_hint = opts
            .only_clips
            .as_ref()
            .map(|s| s.len())
            .unwrap_or_else(|| self.igs_summary.len())
            .max(1);

        self.export_task = Some(ExportTask {
            rx,
            cancel,
            current: 0,
            total: total_hint,
            message: "准备解析 HDMV IGS...".to_string(),
        });
        let wake = ctx.clone();

        std::thread::spawn(move || {
            let res = hdmv::export_hdmv_menus_with_opts(
                &bdmv,
                &out_dir,
                &opts,
                Some(cancel_bg),
                |prog| {
                    let _ = tx.send(ExportMsg::Progress(prog));
                    wake.request_repaint();
                },
            );
            match res {
                Ok(pages) => {
                    let _ = tx.send(ExportMsg::Done(pages, out_dir));
                }
                Err(e) => {
                    let _ = tx.send(ExportMsg::Err(e));
                }
            }
            wake.request_repaint();
        });
    }

    pub fn cancel_hdmv_export(&mut self) {
        if let Some(ref task) = self.export_task {
            task.cancel.store(true, Ordering::Relaxed);
            self.set_toast("正在取消导出...", true, 2);
        }
    }

    pub fn pick_open_folder(&mut self) {
        let start = self.dialog_start_dir();
        if let Some(dir) = rfd::FileDialog::new().set_directory(&start).pick_folder() {
            self.open_path(&dir, None);
        }
    }

    pub fn pick_open_file(&mut self, force_iso_dvd: Option<bool>) {
        let start = self.dialog_start_dir();
        if let Some(file) = rfd::FileDialog::new()
            .set_directory(&start)
            .add_filter(
                "原盘镜像 / 视频",
                &["iso", "m2ts", "mkv", "mp4", "ts", "vob", "bdmv", "ifo"],
            )
            .pick_file()
        {
            self.open_path(&file, force_iso_dvd);
        }
    }

    fn dialog_start_dir(&self) -> PathBuf {
        if !self.cfg.last_dir.is_empty() && Path::new(&self.cfg.last_dir).is_dir() {
            return PathBuf::from(&self.cfg.last_dir);
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let videos = Path::new(&profile).join("Videos");
            if videos.is_dir() {
                return videos;
            }
        }
        PathBuf::from(".")
    }

    fn show_anchored_menu(
        &mut self,
        ctx: &egui::Context,
        btn_rect: egui::Rect,
        entries: &[MenuEntry],
        prefer_above: bool,
    ) -> Option<u32> {
        if let Some(ref mut tip) = self.floating_tip {
            tip.hide();
        }
        let host = self.host.as_ref()?;
        let screen = ctx.screen_rect();
        let anchor = host.egui_rect_to_anchor(btn_rect, screen, prefer_above);
        let dpi = host.dpi_scale(screen);
        show_styled_popup(host.parent_hwnd, self.palette, entries, anchor, dpi)
    }

    pub fn popup_open_menu(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        let mut items = vec![
            MenuEntry::Action {
                id: 1,
                label: "打开原盘 / 合集文件夹...".into(),
                meta: "Ctrl+Shift+O".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 2,
                label: "打开 ISO 镜像 / 视频文件...".into(),
                meta: "Ctrl+O".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 5,
                label: "从剪贴板路径打开".into(),
                meta: "Ctrl+V".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Separator,
            MenuEntry::Action {
                id: 3,
                label: "强制以 Blu-ray 模式打开 ISO...".into(),
                meta: "BD".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 4,
                label: "强制以 DVD 模式打开 ISO...".into(),
                meta: "DVD".into(),
                checked: false,
                enabled: true,
            },
        ];

        let recents: Vec<(String, String, String)> = self
            .cfg
            .recent_discs
            .iter()
            .take(6)
            .map(|r| (r.path.clone(), r.name.clone(), r.badge.clone()))
            .collect();
        if !recents.is_empty() {
            items.push(MenuEntry::Separator);
            items.push(MenuEntry::Header("最近打开".into()));
            for (i, (_, name, badge)) in recents.iter().enumerate() {
                items.push(MenuEntry::Action {
                    id: 100 + i as u32,
                    label: truncate_chars(name, 36),
                    meta: badge.clone(),
                    checked: false,
                    enabled: true,
                });
            }
        }

        let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, false) else {
            return;
        };
        match cmd {
            1 => self.pick_open_folder(),
            2 => self.pick_open_file(None),
            3 => self.pick_open_file(Some(false)),
            4 => self.pick_open_file(Some(true)),
            5 => self.open_from_clipboard_path(),
            n if n >= 100 => {
                if let Some((path, _, _)) = recents.get((n - 100) as usize) {
                    self.open_path(Path::new(path), None);
                }
            }
            _ => {}
        }
    }

    pub fn popup_collection_menu(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        let Some(ref col) = self.collection else { return };
        if col.discs.len() <= 1 {
            return;
        }
        let mut items = vec![MenuEntry::Header(format!(
            "合集碟片 ({})",
            col.discs.len()
        ))];
        for (i, d) in col.discs.iter().enumerate() {
            let meta = if d.is_uhd {
                "UHD".to_string()
            } else {
                d.kind.badge_label().to_string()
            };
            items.push(MenuEntry::Action {
                id: (i + 1) as u32,
                label: format!("{}. {}", i + 1, truncate_chars(&d.short_label, 34)),
                meta,
                checked: i == self.active_disc_idx,
                enabled: true,
            });
        }
        if let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, false) {
            self.activate_disc_index((cmd - 1) as usize);
        }
    }

    pub fn popup_titles(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        if self.snap.titles.is_empty() {
            self.set_toast("当前无可切换标题", true, 2);
            return;
        }
        let cur = self.snap.cur_title;
        let mut items = vec![MenuEntry::Header(format!(
            "标题列表 ({})",
            self.snap.titles.len()
        ))];
        for t in self.snap.titles.iter().take(60) {
            let meta = if t.is_menu && t.duration_ms <= 0 {
                "菜单".to_string()
            } else if t.duration_ms > 0 {
                fmt_ms(t.duration_ms)
            } else {
                String::new()
            };
            let label = if t.is_menu {
                format!("{} [菜单]", t.name)
            } else {
                t.name.clone()
            };
            items.push(MenuEntry::Action {
                id: (t.index + 1) as u32,
                label,
                meta,
                checked: t.index == cur,
                enabled: true,
            });
        }
        if let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) {
            self.send_cmd(VlcCmd::SetTitle((cmd - 1) as i32));
        }
    }

    pub fn popup_chapters(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        if self.snap.chapters.is_empty() {
            self.set_toast("当前标题无章节信息", true, 2);
            return;
        }
        let cur = self.snap.cur_chapter;
        let mut items = vec![MenuEntry::Header(format!(
            "章节 ({})",
            self.snap.chapters.len()
        ))];
        for c in self.snap.chapters.iter().take(80) {
            items.push(MenuEntry::Action {
                id: (c.index + 1) as u32,
                label: c.name.clone(),
                meta: fmt_ms(c.time_offset_ms),
                checked: c.index == cur,
                enabled: true,
            });
        }
        if let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) {
            self.send_cmd(VlcCmd::SetChapter((cmd - 1) as i32));
        }
    }

    pub fn popup_audio_tracks(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        if self.snap.audio_tracks.is_empty() {
            self.set_toast("当前无可切换音轨", true, 2);
            return;
        }
        let cur = self.snap.cur_audio;
        let tracks = self.snap.audio_tracks.clone();
        let mut items = vec![MenuEntry::Header(format!("音轨 ({})", tracks.len()))];
        for (i, t) in tracks.iter().enumerate() {
            items.push(MenuEntry::Action {
                id: (i + 1) as u32,
                label: t.name.clone(),
                meta: if t.id < 0 { "关闭".into() } else { format!("#{}", t.id) },
                checked: t.id == cur,
                enabled: true,
            });
        }
        if let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) {
            if let Some(t) = tracks.get((cmd - 1) as usize) {
                self.send_cmd(VlcCmd::SetAudioTrack(t.id));
                self.set_toast(format!("音轨: {}", t.name), false, 2);
            }
        }
    }

    pub fn popup_sub_tracks(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        if self.snap.spu_tracks.is_empty() {
            self.set_toast("当前无可切换字幕轨", true, 2);
            return;
        }
        let cur = self.snap.cur_spu;
        let tracks = self.snap.spu_tracks.clone();
        let mut items = vec![MenuEntry::Header(format!("字幕轨 ({})", tracks.len()))];
        for (i, t) in tracks.iter().enumerate() {
            items.push(MenuEntry::Action {
                id: (i + 1) as u32,
                label: t.name.clone(),
                meta: if t.id < 0 { "关闭".into() } else { format!("#{}", t.id) },
                checked: t.id == cur,
                enabled: true,
            });
        }
        if let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) {
            if let Some(t) = tracks.get((cmd - 1) as usize) {
                self.send_cmd(VlcCmd::SetSpuTrack(t.id));
                self.set_toast(format!("字幕: {}", t.name), false, 2);
            }
        }
    }

    pub fn popup_region_lang_menu(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        let lock = self
            .active_disc()
            .and_then(|d| d.bdmv_meta.as_ref())
            .map(|m| m.region_lock.clone())
            .unwrap_or_default();

        let header = if let Some(s) = lock.summary_label() {
            format!("蓝光区域码 · {s}")
        } else {
            "蓝光区域码".to_string()
        };

        let mut items = vec![MenuEntry::Header(header)];
        for (i, (code, label)) in [
            ("A", "A 区 (日 / 美 / 港)"),
            ("B", "B 区 (欧 / 德 / 意)"),
            ("C", "C 区 (中 / 俄)"),
        ]
        .iter()
        .enumerate()
        {
            let meta = if lock.is_locked() && lock.allows_region(code) {
                "推荐".to_string()
            } else {
                (*code).to_string()
            };
            items.push(MenuEntry::Action {
                id: (i + 1) as u32,
                label: (*label).to_string(),
                meta,
                checked: self.active_region.eq_ignore_ascii_case(code),
                enabled: true,
            });
        }

        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Header("首选菜单语言".into()));
        let langs = [
            ("", "原盘默认", "Auto"),
            ("zh", "中文", "zho"),
            ("ja", "日本語", "jpn"),
            ("en", "English", "eng"),
            ("de", "Deutsch", "deu"),
            ("it", "Italiano", "ita"),
            ("fr", "Français", "fra"),
        ];
        for (i, (code, label, iso3)) in langs.iter().enumerate() {
            items.push(MenuEntry::Action {
                id: 20 + i as u32,
                label: (*label).to_string(),
                meta: (*iso3).to_string(),
                checked: self.cfg.menu_language.eq_ignore_ascii_case(code),
                enabled: true,
            });
        }

        let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) else {
            return;
        };
        if (1..=3).contains(&cmd) {
            let new_reg = match cmd {
                2 => "B",
                3 => "C",
                _ => "A",
            };
            let mut c = self.cfg.clone();
            c.bluray_region = new_reg.to_string();
            self.reload_engine_with_cfg(c, ctx);
        } else if cmd >= 20 {
            if let Some(&(code, _, _)) = langs.get((cmd - 20) as usize) {
                let mut c = self.cfg.clone();
                c.menu_language = code.to_string();
                self.reload_engine_with_cfg(c, ctx);
            }
        }
    }

    pub fn popup_speed_menu(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        const RATES: [f32; 6] = [0.5, 1.0, 1.5, 2.0, 4.0, 8.0];
        let mut items = vec![MenuEntry::Header("播放倍速".into())];
        for (i, &r) in RATES.iter().enumerate() {
            let (lbl, meta) = if (r - 1.0).abs() < 0.01 {
                ("正常速度".into(), "1.0×".into())
            } else if (r - 8.0).abs() < 0.01 {
                ("跳过片头快进".into(), "8.0× · F".into())
            } else {
                (format!("{r:.1}× 倍速"), format!("{r:.1}×"))
            };
            items.push(MenuEntry::Action {
                id: (i + 1) as u32,
                label: lbl,
                meta,
                checked: (self.local_rate - r).abs() < 0.05,
                enabled: true,
            });
        }
        if let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) {
            if let Some(&r) = RATES.get((cmd - 1) as usize) {
                self.stop_skip_intro(false);
                self.local_rate = r;
                self.send_cmd(VlcCmd::SetRate(r));
            }
        }
    }

    /// 底部快捷 HDR 亮度映射菜单（0ms GPU 免重启热切算法、目标亮度、源峰值与截图映射）。
    pub fn popup_hdr_menu(&mut self, ctx: &egui::Context, btn_rect: egui::Rect) {
        let sig = crate::d3d11_spu_fix::current_hdr_kind();
        let header = format!("HDR 亮度映射 · {}", sig.label());
        let algos = [
            (HdrToneMapAlgo::Bt2390, "推荐"),
            (HdrToneMapAlgo::Mobius, "保真"),
            (HdrToneMapAlgo::Aces, "电影"),
            (HdrToneMapAlgo::Reinhard, "柔和"),
            (HdrToneMapAlgo::Hable, "高反差"),
            (HdrToneMapAlgo::Off, "VLC"),
        ];
        let mut items = vec![MenuEntry::Header(header)];
        for (i, &(algo, tag)) in algos.iter().enumerate() {
            items.push(MenuEntry::Action {
                id: 1 + i as u32,
                label: algo.label().to_string(),
                meta: tag.to_string(),
                checked: self.cfg.hdr_tonemap_algo == algo,
                enabled: true,
            });
        }

        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Header(format!(
            "目标显示亮度 (当前 {} nits)",
            self.cfg.hdr_target_nits
        )));
        let nits_presets: &[(u32, &str)] = &[
            (100, "暗室标准"),
            (120, "均衡推荐"),
            (150, "明亮桌面"),
            (203, "SDR 参考白"),
            (260, "高亮度"),
        ];
        for (i, &(nits, tag)) in nits_presets.iter().enumerate() {
            items.push(MenuEntry::Action {
                id: 20 + i as u32,
                label: format!("{nits} nits"),
                meta: tag.to_string(),
                checked: self.cfg.hdr_target_nits.abs_diff(nits) <= 5,
                enabled: true,
            });
        }

        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Header(format!(
            "源峰值基准 (当前 {} nits)",
            self.cfg.hdr_source_peak
        )));
        let peak_presets: &[u32] = &[1000, 2000, 4000];
        for (i, &pk) in peak_presets.iter().enumerate() {
            items.push(MenuEntry::Action {
                id: 40 + i as u32,
                label: format!("{pk} nits"),
                meta: if pk <= 1000 {
                    "常规盘".into()
                } else {
                    "高动态".into()
                },
                checked: self.cfg.hdr_source_peak.abs_diff(pk) <= 50,
                enabled: true,
            });
        }

        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Action {
            id: 59,
            label: "菜单按钮 / 章节图同步映射 (PQ→SDR)".into(),
            meta: if self.cfg.hdr_spu_tonemap {
                "开".into()
            } else {
                "关".into()
            },
            checked: self.cfg.hdr_spu_tonemap,
            enabled: true,
        });
        items.push(MenuEntry::Action {
            id: 60,
            label: "原生 4K 截图同步 HDR→SDR 映射".into(),
            meta: if self.cfg.hdr_snapshot_tonemap {
                "开".into()
            } else {
                "关".into()
            },
            checked: self.cfg.hdr_snapshot_tonemap,
            enabled: true,
        });
        items.push(MenuEntry::Action {
            id: 61,
            label: "打开精细亮度映射设置...".into(),
            meta: "滑块".into(),
            checked: false,
            enabled: true,
        });

        let Some(cmd) = self.show_anchored_menu(ctx, btn_rect, &items, true) else {
            return;
        };
        if (1..=6).contains(&cmd) {
            if let Some(&(algo, _)) = algos.get((cmd - 1) as usize) {
                self.cfg.hdr_tonemap_algo = algo;
                Self::sync_hdr_params_to_gpu(&self.cfg);
                save_config(&self.cfg);
                self.set_toast(format!("HDR 映射: {}", algo.label()), false, 2);
            }
        } else if (20..25).contains(&cmd) {
            if let Some(&(nits, _)) = nits_presets.get((cmd - 20) as usize) {
                self.cfg.hdr_target_nits = nits;
                Self::sync_hdr_params_to_gpu(&self.cfg);
                save_config(&self.cfg);
                self.set_toast(format!("目标亮度: {nits} nits（实时生效）"), false, 2);
            }
        } else if (40..43).contains(&cmd) {
            if let Some(&pk) = peak_presets.get((cmd - 40) as usize) {
                self.cfg.hdr_source_peak = pk;
                Self::sync_hdr_params_to_gpu(&self.cfg);
                save_config(&self.cfg);
                self.set_toast(format!("源峰值基准: {pk} nits"), false, 2);
            }
        } else if cmd == 59 {
            self.cfg.hdr_spu_tonemap = !self.cfg.hdr_spu_tonemap;
            Self::sync_hdr_params_to_gpu(&self.cfg);
            save_config(&self.cfg);
            self.set_toast(
                if self.cfg.hdr_spu_tonemap {
                    "已开启菜单按钮与章节图 HDR→SDR 映射"
                } else {
                    "已关闭菜单图层 HDR 映射"
                },
                false,
                2,
            );
        } else if cmd == 60 {
            self.cfg.hdr_snapshot_tonemap = !self.cfg.hdr_snapshot_tonemap;
            save_config(&self.cfg);
            self.set_toast(
                if self.cfg.hdr_snapshot_tonemap {
                    "已开启原生 4K 截图同步 HDR→SDR 映射"
                } else {
                    "已关闭原生 4K 截图 HDR 映射（保留原始码值）"
                },
                false,
                2,
            );
        } else if cmd == 61 {
            self.settings_tab = SettingsTab::Hdr;
            self.open_modal(ActiveModal::Settings);
        }
    }

    pub fn handle_video_right_click(&mut self, ctx: &egui::Context, pos: (i32, i32)) {
        if self.active_disc().is_none() {
            return;
        }
        if let Some(ref mut tip) = self.floating_tip {
            tip.hide();
        }
        let Some(ref host) = self.host else { return };
        let hover_lock = self.cfg.disable_menu_mouse_hover;
        let skipping = self.is_intro_skipping();
        let items = vec![
            MenuEntry::Action {
                id: 1,
                label: "无损截图并复制剪贴板".into(),
                meta: "F12".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 9,
                label: "截取含菜单 / 弹窗叠加层画面".into(),
                meta: "Shift+F12".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 2,
                label: "仅保存原生视频帧 PNG".into(),
                meta: String::new(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Separator,
            MenuEntry::Action {
                id: 10,
                label: if skipping {
                    "停止跳过片头（恢复 1×）".into()
                } else {
                    "跳过片头直达主菜单".into()
                },
                meta: "N".into(),
                checked: skipping,
                enabled: true,
            },
            MenuEntry::Action {
                id: 3,
                label: "跳到主菜单 (Top Menu)".into(),
                meta: "M".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 4,
                label: "弹窗菜单 (Pop-up)".into(),
                meta: "P".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 5,
                label: "步进下一帧".into(),
                meta: "E".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Action {
                id: 6,
                label: "暂停 / 继续".into(),
                meta: "Space".into(),
                checked: false,
                enabled: true,
            },
            MenuEntry::Separator,
            MenuEntry::Action {
                id: 8,
                label: "锁定菜单鼠标悬停（防误跳）".into(),
                meta: String::new(),
                checked: hover_lock,
                enabled: true,
            },
            MenuEntry::Action {
                id: 7,
                label: "打开当前截图目录".into(),
                meta: String::new(),
                checked: false,
                enabled: true,
            },
        ];
        let dpi = host.dpi_scale(ctx.screen_rect());
        let (px, py) = if pos == (0, 0) {
            cursor_screen_pos()
        } else {
            pos
        };
        if let Some(cmd) = show_styled_popup(
            host.parent_hwnd,
            self.palette,
            &items,
            MenuAnchor::Cursor(px, py),
            dpi,
        ) {
            match cmd {
                1 => self.request_snapshot(true),
                2 => self.request_snapshot_mode(false, Some(false)),
                9 => self.request_snapshot_mode(true, Some(true)),
                10 => self.toggle_skip_intro(),
                3 => {
                    self.stop_skip_intro(false);
                    self.send_cmd(VlcCmd::GotoTopMenu);
                }
                4 => {
                    self.stop_skip_intro(false);
                    self.send_cmd(VlcCmd::Navigate(NAV_POPUP));
                }
                5 => self.send_cmd(VlcCmd::NextFrame),
                6 => {
                    self.stop_skip_intro(false);
                    self.send_cmd(VlcCmd::TogglePause);
                }
                7 => {
                    let d = self.current_shot_dir();
                    let _ = fs::create_dir_all(&d);
                    open_in_explorer(&d);
                }
                8 => {
                    self.cfg.disable_menu_mouse_hover = !self.cfg.disable_menu_mouse_hover;
                    save_config(&self.cfg);
                    if let Some(ref h) = self.host {
                        h.set_suppress_hover(self.cfg.disable_menu_mouse_hover);
                    }
                    self.set_toast(
                        if self.cfg.disable_menu_mouse_hover {
                            "已开启防悬停误触（推荐用方向键导航菜单）"
                        } else {
                            "已恢复菜单鼠标悬停响应"
                        },
                        false,
                        3,
                    );
                }
                _ => {}
            }
        }
    }

    fn dispatch_key(&mut self, ctx: &egui::Context, key: ForwardedKey) {
        match key {
            ForwardedKey::Escape => {
                if self.modal != ActiveModal::None {
                    self.close_modal();
                } else if self.fullscreen {
                    self.toggle_fullscreen(ctx);
                }
                return;
            }
            ForwardedKey::OpenFile => {
                self.pick_open_file(None);
                return;
            }
            ForwardedKey::OpenFolder => {
                self.pick_open_folder();
                return;
            }
            ForwardedKey::PasteOpen => {
                self.open_from_clipboard_path();
                return;
            }
            ForwardedKey::CommandPalette => {
                if self.modal == ActiveModal::CommandPalette {
                    self.close_modal();
                } else {
                    self.open_modal(ActiveModal::CommandPalette);
                }
                return;
            }
            ForwardedKey::ToggleHelp => {
                if self.modal == ActiveModal::Shortcuts {
                    self.close_modal();
                } else {
                    self.open_modal(ActiveModal::Shortcuts);
                }
                return;
            }
            ForwardedKey::ToggleFullscreen => {
                self.toggle_fullscreen(ctx);
                return;
            }
            ForwardedKey::CopyLatestShot => {
                if let Some(shot) = self.gallery.first() {
                    copy_image_file_async(shot.path.clone());
                    self.set_toast("已复制最新截图到剪贴板", false, 2);
                }
                return;
            }
            _ => {}
        }

        // 若正处于模态层内，仅处理灯箱左右翻页，不触发底层播控
        if let ActiveModal::Lightbox(idx) = self.modal {
            match key {
                ForwardedKey::Left if idx > 0 => {
                    self.modal = ActiveModal::Lightbox(idx - 1);
                    self.lightbox_zoom = 1.0;
                }
                ForwardedKey::Right if idx + 1 < self.gallery.len() => {
                    self.modal = ActiveModal::Lightbox(idx + 1);
                    self.lightbox_zoom = 1.0;
                }
                _ => {}
            }
            return;
        }
        if self.modal != ActiveModal::None || self.active_disc().is_none() {
            return;
        }

        match key {
            ForwardedKey::Snap => self.request_snapshot(true),
            ForwardedKey::SnapComposite => self.request_snapshot_mode(true, Some(true)),
            ForwardedKey::SkipIntro => self.toggle_skip_intro(),
            ForwardedKey::Pause => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::TogglePause);
            }
            ForwardedKey::NextFrame => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::NextFrame);
            }
            ForwardedKey::TopMenu => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::GotoTopMenu);
            }
            ForwardedKey::PopupMenu => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::Navigate(NAV_POPUP));
            }
            ForwardedKey::ToggleFast => {
                self.stop_skip_intro(false);
                self.local_rate = if self.local_rate > 1.5 { 1.0 } else { 8.0 };
                self.send_cmd(VlcCmd::SetRate(self.local_rate));
            }
            ForwardedKey::ToggleMute => {
                self.cfg.muted = !self.cfg.muted;
                save_config(&self.cfg);
                self.send_cmd(VlcCmd::SetMute(self.cfg.muted));
            }
            ForwardedKey::Up => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::Navigate(NAV_UP));
            }
            ForwardedKey::Down => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::Navigate(NAV_DOWN));
            }
            ForwardedKey::Left => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::Navigate(NAV_LEFT));
            }
            ForwardedKey::Right => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::Navigate(NAV_RIGHT));
            }
            ForwardedKey::Enter => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::Navigate(NAV_ACTIVATE));
            }
            ForwardedKey::SeekBack => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::SeekDeltaMs(-10_000));
            }
            ForwardedKey::SeekForward => {
                self.stop_skip_intro(false);
                self.send_cmd(VlcCmd::SeekDeltaMs(10_000));
            }
            _ => {}
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // 1. 视频子窗口 Hook 转发来的按键
        if let Some(keys) = self.host.as_ref().map(|h| h.drain_forwarded_keys()) {
            for k in keys {
                self.dispatch_key(ctx, k);
            }
        }

        // 2. 滚轮调音
        if let Some(steps) = self.host.as_ref().map(|h| h.take_wheel_steps()) {
            if steps != 0 && self.active_disc().is_some() && self.modal == ActiveModal::None {
                self.cfg.volume = (self.cfg.volume + steps * 5).clamp(0, 100);
                if self.cfg.muted && steps > 0 {
                    self.cfg.muted = false;
                    self.send_cmd(VlcCmd::SetMute(false));
                }
                self.send_cmd(VlcCmd::SetVolume(self.cfg.volume));
                save_config(&self.cfg);
                self.set_toast(format!("音量 {}%", self.cfg.volume), false, 1);
            }
        }

        // 3. 当 egui 界面持有焦点时的快捷键（文本输入框聚焦时只响应 Esc 与 Ctrl+K）
        let typing_text = ctx.wants_keyboard_input();
        let mut keys = Vec::new();
        ctx.input(|i| {
            let ctrl = i.modifiers.ctrl || i.modifiers.command;
            let shift = i.modifiers.shift;
            let alt = i.modifiers.alt;

            if alt {
                return;
            }
            if i.key_pressed(egui::Key::Escape) {
                keys.push(ForwardedKey::Escape);
                return;
            }
            if ctrl && i.key_pressed(egui::Key::K) {
                keys.push(ForwardedKey::CommandPalette);
                return;
            }
            if typing_text {
                return;
            }

            if ctrl {
                if i.key_pressed(egui::Key::O) {
                    keys.push(if shift {
                        ForwardedKey::OpenFolder
                    } else {
                        ForwardedKey::OpenFile
                    });
                } else if i.key_pressed(egui::Key::V) {
                    keys.push(ForwardedKey::PasteOpen);
                } else if i.key_pressed(egui::Key::C) {
                    keys.push(ForwardedKey::CopyLatestShot);
                }
                return;
            }

            if shift {
                if i.key_pressed(egui::Key::ArrowLeft) {
                    keys.push(ForwardedKey::SeekBack);
                }
                if i.key_pressed(egui::Key::ArrowRight) {
                    keys.push(ForwardedKey::SeekForward);
                }
                if i.key_pressed(egui::Key::F12) {
                    keys.push(ForwardedKey::SnapComposite);
                }
                return;
            }

            if i.key_pressed(egui::Key::F1) {
                keys.push(ForwardedKey::ToggleHelp);
            }
            if i.key_pressed(egui::Key::F11) {
                keys.push(ForwardedKey::ToggleFullscreen);
            }
            if i.key_pressed(egui::Key::F12) || i.key_pressed(egui::Key::S) {
                keys.push(ForwardedKey::Snap);
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                keys.push(ForwardedKey::Up);
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                keys.push(ForwardedKey::Down);
            }
            if i.key_pressed(egui::Key::ArrowLeft) {
                keys.push(ForwardedKey::Left);
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                keys.push(ForwardedKey::Right);
            }
            if i.key_pressed(egui::Key::Enter) {
                keys.push(ForwardedKey::Enter);
            }
            if i.key_pressed(egui::Key::P) {
                keys.push(ForwardedKey::PopupMenu);
            }
            if i.key_pressed(egui::Key::M) {
                keys.push(ForwardedKey::TopMenu);
            }
            if i.key_pressed(egui::Key::N) {
                keys.push(ForwardedKey::SkipIntro);
            }
            if i.key_pressed(egui::Key::Space) {
                keys.push(ForwardedKey::Pause);
            }
            if i.key_pressed(egui::Key::E) {
                keys.push(ForwardedKey::NextFrame);
            }
            if i.key_pressed(egui::Key::F) {
                keys.push(ForwardedKey::ToggleFast);
            }
            if i.key_pressed(egui::Key::X) {
                keys.push(ForwardedKey::ToggleMute);
            }
            if i.key_pressed(egui::Key::OpenBracket) {
                keys.push(ForwardedKey::SeekBack);
            }
            if i.key_pressed(egui::Key::CloseBracket) {
                keys.push(ForwardedKey::SeekForward);
            }
        });
        for k in keys {
            self.dispatch_key(ctx, k);
        }
    }

    fn poll_async(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(ref w) = self.worker {
            while let Ok(ev) = w.event_rx.try_recv() {
                events.push(ev);
            }
            self.snap = w.snapshot();
        }

        for ev in events {
            match ev {
                VlcEvent::EngineReady {
                    vlc_version,
                    vlc_dir,
                    bdj_ready,
                } => {
                    self.engine_version = vlc_version;
                    self.engine_dir = Some(vlc_dir);
                    self.bdj_ready = bdj_ready;
                    self.init_err = None;
                    if let Some(init) = self.initial_open.take() {
                        self.open_path(&init, None);
                    }
                }
                VlcEvent::EngineError(err) => {
                    self.init_err = Some(err);
                }
                VlcEvent::Toast { msg, warn, secs } => {
                    self.set_toast(msg, warn, secs);
                }
                VlcEvent::SnapshotDone(res) => {
                    let hdr_tag = if res.hdr_mapped { " · HDR→SDR" } else { "" };
                    let suffix = if res.copied_clipboard {
                        " · 已复制剪贴板"
                    } else {
                        ""
                    };
                    let shot_path = res.path.clone();
                    self.push_gallery_texture(
                        ctx,
                        res.path,
                        res.width,
                        res.height,
                        res.file_bytes,
                        res.thumb_w,
                        res.thumb_h,
                        res.thumb_rgba,
                        res.time_label,
                        true,
                    );
                    self.set_toast(
                        format!("已截无损图 {}×{}{hdr_tag}{suffix}", res.width, res.height),
                        false,
                        3,
                    );
                    if self.cfg.png_optipng_enabled {
                        self.png_opt_worker.enqueue(
                            shot_path.clone(),
                            self.cfg.png_optipng_level,
                            self.cfg.optipng_path.clone(),
                        );
                        if self.cfg.image_host_auto_upload {
                            self.pending_auto_upload.insert(shot_path);
                        }
                    } else if self.cfg.image_host_auto_upload {
                        self.upload_shot(shot_path, false);
                    }
                }
                VlcEvent::ExistingShotsLoaded { disc_key, items } => {
                    if disc_key == self.active_disc_key {
                        for item in items {
                            self.push_gallery_texture(
                                ctx,
                                item.path,
                                item.width,
                                item.height,
                                item.file_bytes,
                                item.thumb_w,
                                item.thumb_h,
                                item.thumb_rgba,
                                item.time_label,
                                false,
                            );
                        }
                    }
                }
            }
        }

        // 拖入原盘 / ISO / 视频文件
        let dropped: Option<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()));
        if let Some(path) = dropped {
            self.close_modal();
            self.open_path(&path, None);
        }

        // 视频区右键 -> 弹出统一 DWM 圆角快捷菜单
        if let Some(pos) = self.host.as_ref().and_then(|h| h.take_right_click()) {
            if self.modal == ActiveModal::None {
                self.handle_video_right_click(ctx, pos);
            }
        }

        // 视频区左键点击信号：若跳过片头中则立即刹停；若为纯遥控器型 BD-J 盘则温和提醒使用方向键 + Enter
        if self
            .host
            .as_ref()
            .map(|h| h.take_video_left_click())
            .unwrap_or(false)
            && self.modal == ActiveModal::None
        {
            if self.intro_skip.active {
                self.stop_skip_intro(true);
            } else if let Some(disc) = self.active_disc() {
                let mouse_no = disc
                    .bdmv_meta
                    .as_ref()
                    .and_then(|m| m.bdj_mouse_capable)
                    == Some(false);
                if mouse_no && self.is_likely_menu_state() {
                    let cooled = self
                        .last_bdj_mouse_hint
                        .map(|t| t.elapsed() >= Duration::from_secs(12))
                        .unwrap_or(true);
                    if cooled {
                        self.last_bdj_mouse_hint = Some(Instant::now());
                        self.set_toast(
                            "该 BD-J 原盘未实现鼠标接口，请直接按键盘 ↑↓←→ 与 Enter 选择",
                            false,
                            4,
                        );
                    }
                }
            }
        }

        // 接收后台 D3D11 原生分辨率合成截图结果
        let mut cap_msgs = Vec::new();
        while let Ok(m) = self.native_cap_rx.try_recv() {
            cap_msgs.push(m);
        }
        for msg in cap_msgs {
            match msg {
                NativeCapMsg::Ready {
                    dest,
                    copy_cb,
                    frame,
                } => {
                    if let Some(ref w) = self.worker {
                        w.submit_external_rgba_snapshot(
                            dest,
                            frame.width,
                            frame.height,
                            frame.rgba,
                            frame.hdr_mapped,
                            copy_cb,
                        );
                    }
                }
                NativeCapMsg::Fallback {
                    dest,
                    copy_cb,
                    video_size,
                } => {
                    let mut handled = false;
                    if let Some(ref host) = self.host {
                        if host.capture_composite_png(&dest, video_size).is_ok() {
                            if let Some(ref w) = self.worker {
                                w.submit_external_snapshot(dest.clone(), copy_cb);
                            }
                            handled = true;
                        }
                    }
                    if !handled {
                        self.send_cmd(VlcCmd::TakeSnapshot {
                            dest,
                            copy_clipboard: copy_cb,
                            hdr_tonemap: self.cfg.hdr_snapshot_tonemap,
                        });
                    }
                }
            }
        }

        // 接收 Slow.pics 登录态异步校验结果
        if let Some(ref rx) = self.slowpics_verify_rx {
            if let Ok(res) = rx.try_recv() {
                self.slowpics_verify_rx = None;
                match res {
                    Ok(true) => {
                        let msg = "已登录 Slow.pics 账号，上传合集可归属管理并删除".to_string();
                        self.slowpics_verify_status = Some((true, msg.clone()));
                        self.set_toast(msg, false, 4);
                    }
                    Ok(false) => {
                        let msg = "未填 Cookie（当前为匿名模式，无法删除已传合集）".to_string();
                        self.slowpics_verify_status = Some((false, msg.clone()));
                        self.set_toast(msg, true, 4);
                    }
                    Err(e) => {
                        self.slowpics_verify_status = Some((false, e.clone()));
                        self.set_toast(e, true, 5);
                    }
                }
            }
        }

        // 接收图床异步上传结果
        let mut upload_msgs = Vec::new();
        while let Ok(m) = self.upload_rx.try_recv() {
            upload_msgs.push(m);
        }
        for msg in upload_msgs {
            match msg {
                UploadMsg::Single { path, result } => {
                    self.uploading_shots.remove(&path);
                    match result {
                        Ok(uploaded) => {
                            let text = uploaded.format_with(self.cfg.image_host_link_format);
                            self.uploaded_shots.insert(path, uploaded);
                            let msg = format!(
                                "图床上传成功 · 已复制 ({})",
                                self.cfg.image_host_link_format.label()
                            );
                            self.copy_text_to_clipboard(text, &msg);
                        }
                        Err(e) => {
                            self.set_toast(format!("图床上传失败: {e}"), true, 5);
                        }
                    }
                }
                UploadMsg::BatchDone { results } => {
                    self.batch_uploading = false;
                    let mut ok_cnt = 0usize;
                    let mut err_cnt = 0usize;
                    let mut last_err = String::new();
                    for (path, res) in results {
                        self.uploading_shots.remove(&path);
                        match res {
                            Ok(u) => {
                                self.uploaded_shots.insert(path, u);
                                ok_cnt += 1;
                            }
                            Err(e) => {
                                err_cnt += 1;
                                last_err = e;
                            }
                        }
                    }
                    let fmt = self.cfg.image_host_link_format;
                    let mut seen_lines = HashSet::new();
                    let all_lines: Vec<String> = self
                        .gallery
                        .iter()
                        .filter_map(|g| self.uploaded_shots.get(&g.path).map(|u| u.format_with(fmt)))
                        .filter(|line| seen_lines.insert(line.clone()))
                        .collect();
                    if !all_lines.is_empty() {
                        if let Ok(mut cb) = Clipboard::new() {
                            let _ = cb.set_text(all_lines.join("\n"));
                        }
                    }
                    if err_cnt == 0 {
                        let summary = if all_lines.len() == 1 && ok_cnt > 1 {
                            format!("批量上传完成 ({ok_cnt} 张) · 已复制合集链接")
                        } else {
                            format!(
                                "批量上传完成 ({ok_cnt} 张) · 已复制全部 {} 条链接",
                                all_lines.len()
                            )
                        };
                        self.set_toast(summary, false, 4);
                    } else {
                        self.set_toast(
                            format!("批量上传完成：成功 {ok_cnt}、失败 {err_cnt} ({last_err})"),
                            true,
                            5,
                        );
                    }
                }
            }
        }

        // 接收后台 OptiPNG 无损体积优化结果
        let mut opt_done = Vec::new();
        while let Some(res) = self.png_opt_worker.try_recv() {
            opt_done.push(res);
        }
        for res in opt_done {
            if let Some(item) = self.gallery.iter_mut().find(|g| g.path == res.path) {
                item.file_bytes = res.after_bytes;
            }
            if res.saved_bytes() > 0 && !self.batch_uploading && self.uploading_shots.is_empty() {
                self.set_toast(
                    format!(
                        "{} 无损瘦身: {} → {} (-{:.1}%)",
                        res.engine,
                        format_bytes(res.before_bytes),
                        format_bytes(res.after_bytes),
                        res.saved_percent()
                    ),
                    false,
                    3,
                );
            }
            if self.pending_auto_upload.remove(&res.path) {
                self.upload_shot(res.path, false);
            }
        }

        // 接收后台 BDInfo 扫描结果
        if let Some(ref rx) = self.bdinfo_rx {
            if let Ok((key, res)) = rx.try_recv() {
                if key == self.active_disc_key {
                    self.bdinfo_loading = false;
                    match res {
                        Ok(rep) => {
                            self.bdinfo_report = Some(rep);
                            self.bdinfo_err = None;
                            self.bdinfo_selected_pl = 0;
                        }
                        Err(e) => {
                            self.bdinfo_err = Some(e);
                        }
                    }
                }
                self.bdinfo_rx = None;
            }
        }

        // 推进一键跳过片头 / 自动跳过片头状态机
        self.tick_intro_skip();

        // 后台 HDMV 导出进度与结果（完全后台化缩略图，零主线程阻塞）
        let mut finished = false;
        let mut done_pages: Option<(Vec<hdmv::ExportedPage>, PathBuf)> = None;
        let mut err_msg: Option<String> = None;
        if let Some(ref mut task) = self.export_task {
            while let Ok(msg) = task.rx.try_recv() {
                match msg {
                    ExportMsg::Progress(p) => {
                        task.current = p.current;
                        task.total = p.total.max(1);
                        task.message = p.message;
                    }
                    ExportMsg::Done(pages, dir) => {
                        done_pages = Some((pages, dir));
                        finished = true;
                    }
                    ExportMsg::Err(e) => {
                        err_msg = Some(e);
                        finished = true;
                    }
                }
            }
        }
        if finished {
            self.export_task = None;
            if let Some((pages, dir)) = done_pages {
                let count = pages.len();
                self.set_toast(format!("已离线导出 {count} 页 HDMV 菜单"), false, 4);
                if count > 0 {
                    // 异步加载刚导出的最新缩略图（最多 24 张）到画廊
                    if let Some(ref w) = self.worker {
                        w.load_existing_shots(self.active_disc_key.clone(), dir.clone());
                    }
                    open_in_explorer(&dir);
                }
            } else if let Some(e) = err_msg {
                self.set_toast(e, true, 4);
            }
        }

        if let Some((_, _, exp)) = self.toast {
            if Instant::now() >= exp {
                self.toast = None;
            }
        }

        // 记忆窗口尺寸（非全屏、防抖 1.5s 落盘）
        if !self.fullscreen {
            let sz = ctx.screen_rect().size();
            let cur = [sz.x.round(), sz.y.round()];
            if (cur[0] - self.last_window_size[0]).abs() > 8.0
                || (cur[1] - self.last_window_size[1]).abs() > 8.0
            {
                if self.last_size_save.elapsed() >= Duration::from_millis(1500) {
                    self.last_window_size = cur;
                    self.cfg.window_size = cur;
                    save_config(&self.cfg);
                    self.last_size_save = Instant::now();
                }
            }
        }
    }
}

impl eframe::App for DiscSnapApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::tooltip::begin_frame();
        self.poll_async(ctx);
        self.handle_shortcuts(ctx);
        // 智能自适应重绘节拍：空闲欢迎页/暂停态降至 1Hz（近 0% CPU），播放态 4Hz，快进跳片头 11Hz
        let has_active_task = self.export_task.is_some()
            || !self.uploading_shots.is_empty()
            || self.bdinfo_loading
            || self.toast.is_some();
        let repaint_ms = if self.intro_skip.active {
            90
        } else if self.active_disc().is_some() && (self.snap.playing || has_active_task) {
            240
        } else if has_active_task {
            250
        } else {
            1000
        };
        ctx.request_repaint_after(Duration::from_millis(repaint_ms));

        // 确保 Airspace 模态协调与 VLC 渲染子线程输入 Hook 每帧一致
        let modal_open = self.modal != ActiveModal::None;
        if let Some(ref mut h) = self.host {
            h.set_modal_occluded(modal_open);
            h.ensure_child_hooks();
        }

        if !self.fullscreen {
            top_bar::show(self, ctx);
        }
        bottom_bar::show(self, ctx);
        if self.cfg.show_side_panel && !self.fullscreen {
            side_panel::show(self, ctx);
        }
        stage::show(self, ctx);

        if self.modal != ActiveModal::None {
            overlays::show(self, ctx);
        }

        // 同步独立顶层 Win32 DWM 圆角浮层 Tooltip（永远浮于视频上方、零 Airspace 裁切）
        if let (Some(ref host), Some(ref mut tip)) = (self.host.as_ref(), self.floating_tip.as_mut()) {
            tip.sync(
                host.parent_hwnd,
                host.client_size(),
                ctx.screen_rect(),
                self.palette,
                true,
            );
            if tip.needs_fast_repaint() {
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }
    }
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}
