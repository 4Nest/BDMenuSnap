//! 应用配置持久化、路径规范化与最近打开历史管理。
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 剥离 Windows 扩展路径前缀（`\\?\` 与 `\\?\UNC\`），防止污染配置与资源管理器参数。
pub fn strip_win_verbatim_str(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

pub fn normalize_path(p: &Path) -> PathBuf {
    PathBuf::from(strip_win_verbatim_str(&p.to_string_lossy()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HwDecodeMode {
    /// 自动探测（兼顾菜单刷新流畅与 4K 硬件加速）
    Auto,
    /// 强制 D3D11VA 硬解
    D3d11va,
    /// 纯软件解码（老旧/特殊蓝光菜单或 Still 静帧兼容性最高）
    Software,
}

impl Default for HwDecodeMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl HwDecodeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动 (推荐)",
            Self::D3d11va => "D3D11VA 硬解",
            Self::Software => "软件解码 (菜单最稳)",
        }
    }

    pub fn vlc_arg(self) -> &'static str {
        match self {
            Self::Auto => "--avcodec-hw=any",
            Self::D3d11va => "--avcodec-hw=d3d11va",
            Self::Software => "--avcodec-hw=none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    /// 智能模式（默认）：菜单页自动捕获含 HDMV/BD-J 按钮的完整画面；正片走原生编码分辨率截图
    Smart,
    /// 始终截取所见即所得画面（含所有 HDMV / BD-J 菜单与正片弹窗图层）
    Composite,
    /// 始终仅截取 VLC 原生视频帧（纯无菜单层、完整片源分辨率）
    NativeVideo,
}

impl Default for CaptureMode {
    fn default() -> Self {
        Self::Smart
    }
}

impl CaptureMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Smart => "智能 (推荐)",
            Self::Composite => "始终含菜单图层",
            Self::NativeVideo => "仅原生视频帧",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShotNaming {
    /// `<原盘名>_YYYYMMDD_HHMMSS_mmm.png`
    DiscTimestamp,
    /// `<原盘名>_T01C02_00-12-34.png`
    DiscTitleTimecode,
}

impl Default for ShotNaming {
    fn default() -> Self {
        Self::DiscTimestamp
    }
}

impl ShotNaming {
    pub fn label(self) -> &'static str {
        match self {
            Self::DiscTimestamp => "原盘名 + 精确时间戳",
            Self::DiscTitleTimecode => "原盘名 + 标题章节 + 时间码",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Dark
    }
}

/// HDR → SDR 实时色调与亮度映射算法（GPU 着色器与原生 4K 截图共用同一数学管线）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HdrToneMapAlgo {
    /// ITU-R BT.2390 EETF（PQ 域 Hermite 平滑滚降 + 保持色相 + 柔和色域压缩）
    Bt2390,
    /// Mobius（膝点以下 1:1 保留暗部与肤色，高光双曲压缩）
    Mobius,
    /// ACES Filmic（电影感高光滚降）
    Aces,
    /// Reinhard（平滑柔和、高光自然过渡）
    Reinhard,
    /// Hable（修正曝光归一化的 Uncharted 2 曲线）
    Hable,
    /// 关闭自定义映射，沿用 VLC 原生着色器
    Off,
}

impl Default for HdrToneMapAlgo {
    fn default() -> Self {
        Self::Bt2390
    }
}

impl HdrToneMapAlgo {
    pub const ALL: [Self; 6] = [
        Self::Bt2390,
        Self::Mobius,
        Self::Aces,
        Self::Reinhard,
        Self::Hable,
        Self::Off,
    ];

    pub fn id(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Bt2390 => 1,
            Self::Mobius => 2,
            Self::Aces => 3,
            Self::Reinhard => 4,
            Self::Hable => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bt2390 => "BT.2390 (推荐)",
            Self::Mobius => "Mobius",
            Self::Aces => "ACES Filmic",
            Self::Reinhard => "Reinhard",
            Self::Hable => "Hable",
            Self::Off => "关闭 (VLC 原生)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Bt2390 => "BT.2390",
            Self::Mobius => "Mobius",
            Self::Aces => "ACES",
            Self::Reinhard => "Reinhard",
            Self::Hable => "Hable",
            Self::Off => "原生",
        }
    }
}

/// D3D11 输出色彩空间策略（对应 VLC `--d3d11-hdr-mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HdrOutputMode {
    /// 始终映射至 SDR 输出（SDR 屏与截图色彩最稳）
    ForceSdr,
    /// 跟随 Windows 显示器 HDR 开关自动选择
    Auto,
    /// 强制 HDR10 直通输出（仅 HDR 显示器使用）
    Passthrough,
}

impl Default for HdrOutputMode {
    fn default() -> Self {
        Self::ForceSdr
    }
}

impl HdrOutputMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::ForceSdr => "映射至 SDR (推荐)",
            Self::Auto => "自动适配屏幕",
            Self::Passthrough => "HDR 直通",
        }
    }

    pub fn vlc_arg(self) -> &'static str {
        match self {
            Self::ForceSdr => "--d3d11-hdr-mode=never",
            Self::Auto => "--d3d11-hdr-mode=auto",
            Self::Passthrough => "--d3d11-hdr-mode=always",
        }
    }
}

/// 截图一键上传图床服务商。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImageHostProvider {
    /// Pixhost：免 API Key 开箱即用，PT 发种常用（支持缩略图 BBCode 与直链推导）
    Pixhost,
    /// Slow.pics：免 API Key 开箱即用，自动关闭 Optimize images 保留原画无损 PNG，支持批量打包为单个合集
    SlowPics,
    /// PicX (picx.cx)：基于 Chevereto v4 API，仅需填写 API Key
    Picx,
    /// ImgBB：支持直链、展示页与缩略图（需 API Key）
    Imgbb,
    /// Chevereto v3/v4 兼容图床（需接口 URL + API Key）
    Chevereto,
    /// Lsky Pro 兰空图床（需接口 URL + Bearer Token）
    Lsky,
    /// 自定义通用 HTTP Multipart 图床接口
    Custom,
}

impl<'de> Deserialize<'de> for ImageHostProvider {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "Pixhost" => Self::Pixhost,
            "SlowPics" => Self::SlowPics,
            "Picx" => Self::Picx,
            "Imgbb" => Self::Imgbb,
            "Chevereto" => Self::Chevereto,
            "Lsky" => Self::Lsky,
            "Custom" => Self::Custom,
            // 兼容旧配置中已移除的 Ptpimg 或其它历史值，平滑回退到默认免 Key 图床
            _ => Self::Pixhost,
        })
    }
}

impl Default for ImageHostProvider {
    fn default() -> Self {
        Self::Pixhost
    }
}

impl ImageHostProvider {
    pub const ALL: [Self; 7] = [
        Self::Pixhost,
        Self::SlowPics,
        Self::Picx,
        Self::Imgbb,
        Self::Chevereto,
        Self::Lsky,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pixhost => "Pixhost (免Key)",
            Self::SlowPics => "Slow.pics",
            Self::Picx => "PicX (picx.cx)",
            Self::Imgbb => "ImgBB",
            Self::Chevereto => "Chevereto",
            Self::Lsky => "Lsky Pro",
            Self::Custom => "自定义 HTTP",
        }
    }

    pub fn needs_endpoint(self) -> bool {
        matches!(self, Self::Chevereto | Self::Lsky | Self::Custom)
    }

    pub fn needs_api_key(self) -> bool {
        matches!(
            self,
            Self::Picx | Self::Imgbb | Self::Chevereto | Self::Lsky
        )
    }

    pub fn default_endpoint_hint(self) -> &'static str {
        match self {
            Self::Chevereto => "https://example.com/api/1/upload",
            Self::Lsky => "https://example.com/api/v1/upload",
            Self::Custom => "https://example.com/upload",
            _ => "",
        }
    }
}

/// 图床上传成功后的自动复制格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageLinkFormat {
    /// `[url=...][img]...[/img][/url]`（无缩略图时退化为 `[img]...[/img]`）
    BbcodeThumb,
    /// `[img]https://...[/img]`
    Bbcode,
    /// `https://...`
    DirectUrl,
    /// `![](https://...)`
    Markdown,
}

impl Default for ImageLinkFormat {
    fn default() -> Self {
        Self::BbcodeThumb
    }
}

impl ImageLinkFormat {
    pub const ALL: [Self; 4] = [
        Self::BbcodeThumb,
        Self::Bbcode,
        Self::DirectUrl,
        Self::Markdown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::BbcodeThumb => "BBCode 缩略图",
            Self::Bbcode => "BBCode 原图",
            Self::DirectUrl => "原图直链",
            Self::Markdown => "Markdown",
        }
    }
}

fn default_upload_field_name() -> String {
    "file".to_string()
}

fn default_optipng_level() -> u8 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentDisc {
    pub path: String,
    pub name: String,
    pub badge: String,
    #[serde(default)]
    pub is_uhd: bool,
    #[serde(default = "default_one")]
    pub disc_count: usize,
    #[serde(default)]
    pub opened_at: i64,
}

fn default_one() -> usize {
    1
}
fn default_true() -> bool {
    true
}
fn default_region() -> String {
    "A".to_string()
}
fn default_caching() -> u32 {
    350
}
fn default_volume() -> i32 {
    75
}
fn default_hdr_target_nits() -> u32 {
    120
}
fn default_hdr_source_peak() -> u32 {
    1000
}
fn default_window_size() -> [f32; 2] {
    [1360.0, 820.0]
}
fn default_shots_dir() -> String {
    crate::vlc::project_root()
        .join("Shots")
        .to_string_lossy()
        .to_string()
}
fn default_last_dir() -> String {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let videos = Path::new(&profile).join("Videos");
        if videos.is_dir() {
            return videos.to_string_lossy().to_string();
        }
    }
    String::new()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_shots_dir")]
    pub shots_dir: String,
    #[serde(default = "default_true")]
    pub right_click_direct: bool,
    #[serde(default = "default_last_dir")]
    pub last_dir: String,
    #[serde(default)]
    pub custom_vlc: String,
    #[serde(default)]
    pub custom_java: String,

    // 播放与蓝光参数
    #[serde(default = "default_region")]
    pub bluray_region: String,
    #[serde(default = "default_true")]
    pub auto_match_region: bool,
    /// 打开蓝光原盘时自动跳过片头版权警告、工作室 Logo 与预告片直达主菜单
    #[serde(default)]
    pub auto_skip_intro: bool,
    #[serde(default)]
    pub menu_language: String,
    #[serde(default)]
    pub hw_decode: HwDecodeMode,
    #[serde(default = "default_caching")]
    pub disc_caching_ms: u32,
    /// 开启后拦截视频区鼠标移动，避免日版蓝光菜单 auto_action 按钮因光标停留误触跳页
    #[serde(default)]
    pub disable_menu_mouse_hover: bool,

    // 截图与导出偏好
    #[serde(default)]
    pub capture_mode: CaptureMode,
    #[serde(default)]
    pub shot_naming: ShotNaming,
    #[serde(default)]
    pub hdmv_export_overlay_only: bool,
    #[serde(default = "default_true")]
    pub hdmv_hdr_tonemap: bool,

    // HDR 亮度与色调映射
    #[serde(default)]
    pub hdr_tonemap_algo: HdrToneMapAlgo,
    #[serde(default)]
    pub hdr_output_mode: HdrOutputMode,
    /// 目标 SDR 参考白亮度（nits）：值越低画面越明亮通透（默认 120 nits，贴近官方 SDR 母版）
    #[serde(default = "default_hdr_target_nits")]
    pub hdr_target_nits: u32,
    /// 源片 HDR 峰值上限（nits，常见 1000 / 2000 / 4000）
    #[serde(default = "default_hdr_source_peak")]
    pub hdr_source_peak: u32,
    /// 截取原生 4K 视频帧时自动应用同款 HDR → SDR 映射
    #[serde(default = "default_true")]
    pub hdr_snapshot_tonemap: bool,
    /// 4K HDR10 菜单页的 BD-J 按钮、章节缩略图与 PGS 字幕层同步执行 PQ + BT.2020 → SDR 映射
    #[serde(default = "default_true")]
    pub hdr_spu_tonemap: bool,

    // 图床一键上传配置
    #[serde(default)]
    pub image_host_provider: ImageHostProvider,
    #[serde(default)]
    pub image_host_endpoint: String,
    #[serde(default)]
    pub image_host_api_key: String,
    #[serde(default = "default_upload_field_name")]
    pub image_host_field_name: String,
    #[serde(default)]
    pub image_host_custom_header: String,
    #[serde(default)]
    pub image_host_json_path: String,
    #[serde(default)]
    pub image_host_proxy: String,
    #[serde(default)]
    pub image_host_link_format: ImageLinkFormat,
    #[serde(default)]
    pub image_host_auto_upload: bool,
    /// Slow.pics 账号登录 Cookie（可选，如 `SLW_SESSION=...` 或完整浏览器 Cookie；填写后上传归属个人账号可随时删图）
    #[serde(default)]
    pub slowpics_cookie: String,
    /// Slow.pics 持久化 Browser ID（可选 UUID，用于在匿名或非登录状态下也能按 Browser ID 找回管理上传）
    #[serde(default)]
    pub slowpics_browser_id: String,

    // PNG 无损压缩降体积（OptiPNG）
    #[serde(default = "default_true")]
    pub png_optipng_enabled: bool,
    #[serde(default = "default_optipng_level")]
    pub png_optipng_level: u8,
    #[serde(default)]
    pub optipng_path: String,

    // 外观与工作台记忆
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default = "default_true")]
    pub show_side_panel: bool,
    #[serde(default = "default_volume")]
    pub volume: i32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_window_size")]
    pub window_size: [f32; 2],

    // 最近打开历史（最多 12 条）
    #[serde(default)]
    pub recent_discs: Vec<RecentDisc>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            shots_dir: default_shots_dir(),
            right_click_direct: true,
            last_dir: default_last_dir(),
            custom_vlc: String::new(),
            custom_java: String::new(),
            bluray_region: default_region(),
            auto_match_region: true,
            auto_skip_intro: false,
            menu_language: String::new(),
            hw_decode: HwDecodeMode::default(),
            disc_caching_ms: default_caching(),
            disable_menu_mouse_hover: false,
            capture_mode: CaptureMode::default(),
            shot_naming: ShotNaming::default(),
            hdmv_export_overlay_only: false,
            hdmv_hdr_tonemap: true,
            hdr_tonemap_algo: HdrToneMapAlgo::default(),
            hdr_output_mode: HdrOutputMode::default(),
            hdr_target_nits: default_hdr_target_nits(),
            hdr_source_peak: default_hdr_source_peak(),
            hdr_snapshot_tonemap: true,
            hdr_spu_tonemap: true,
            image_host_provider: ImageHostProvider::default(),
            image_host_endpoint: String::new(),
            image_host_api_key: String::new(),
            image_host_field_name: default_upload_field_name(),
            image_host_custom_header: String::new(),
            image_host_json_path: String::new(),
            image_host_proxy: String::new(),
            image_host_link_format: ImageLinkFormat::default(),
            image_host_auto_upload: false,
            slowpics_cookie: String::new(),
            slowpics_browser_id: String::new(),
            png_optipng_enabled: true,
            png_optipng_level: default_optipng_level(),
            optipng_path: String::new(),
            theme_mode: ThemeMode::default(),
            show_side_panel: true,
            volume: default_volume(),
            muted: false,
            window_size: default_window_size(),
            recent_discs: Vec::new(),
        }
    }
}

impl AppConfig {
    /// 清洗并规范化配置内所有路径字段及参数范围。
    pub fn sanitize(&mut self) {
        self.shots_dir = strip_win_verbatim_str(self.shots_dir.trim());
        if self.shots_dir.is_empty() {
            self.shots_dir = default_shots_dir();
        }
        self.last_dir = strip_win_verbatim_str(self.last_dir.trim());
        self.custom_vlc = strip_win_verbatim_str(self.custom_vlc.trim());
        self.custom_java = strip_win_verbatim_str(self.custom_java.trim());
        self.optipng_path = strip_win_verbatim_str(self.optipng_path.trim());
        self.png_optipng_level = self.png_optipng_level.clamp(1, 5);

        let reg = self.bluray_region.trim().to_ascii_uppercase();
        self.bluray_region = match reg.as_str() {
            "A" | "B" | "C" => reg,
            _ => "A".to_string(),
        };
        self.disc_caching_ms = self.disc_caching_ms.clamp(150, 2000);
        self.hdr_target_nits = self.hdr_target_nits.clamp(60, 350);
        self.hdr_source_peak = self.hdr_source_peak.clamp(400, 10000);
        self.volume = self.volume.clamp(0, 100);
        self.window_size[0] = self.window_size[0].clamp(960.0, 3840.0);
        self.window_size[1] = self.window_size[1].clamp(560.0, 2160.0);
        self.image_host_endpoint = self.image_host_endpoint.trim().to_string();
        self.image_host_api_key = self.image_host_api_key.trim().to_string();
        self.image_host_field_name = self.image_host_field_name.trim().to_string();
        if self.image_host_field_name.is_empty() {
            self.image_host_field_name = default_upload_field_name();
        }
        self.image_host_custom_header = self.image_host_custom_header.trim().to_string();
        self.image_host_json_path = self.image_host_json_path.trim().to_string();
        self.image_host_proxy = self.image_host_proxy.trim().to_string();

        for r in &mut self.recent_discs {
            r.path = strip_win_verbatim_str(&r.path);
        }
        self.recent_discs.truncate(12);
    }

    pub fn push_recent(
        &mut self,
        path: &Path,
        name: String,
        badge: String,
        is_uhd: bool,
        disc_count: usize,
    ) {
        let norm = strip_win_verbatim_str(&path.to_string_lossy());
        self.recent_discs
            .retain(|r| !r.path.eq_ignore_ascii_case(&norm));
        self.recent_discs.insert(
            0,
            RecentDisc {
                path: norm,
                name,
                badge,
                is_uhd,
                disc_count: disc_count.max(1),
                opened_at: Utc::now().timestamp(),
            },
        );
        self.recent_discs.truncate(12);
    }
}

pub fn config_path() -> PathBuf {
    crate::vlc::project_root().join("config.json")
}

pub fn load_config() -> AppConfig {
    let mut cfg = if let Ok(text) = fs::read_to_string(config_path()) {
        serde_json::from_str::<AppConfig>(&text).unwrap_or_default()
    } else {
        AppConfig::default()
    };
    cfg.sanitize();
    cfg
}

pub fn save_config(cfg: &AppConfig) {
    let mut cleaned = cfg.clone();
    cleaned.sanitize();
    if let Ok(text) = serde_json::to_string_pretty(&cleaned) {
        let _ = fs::write(config_path(), text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_handles_local_and_unc() {
        assert_eq!(
            strip_win_verbatim_str(r"\\?\C:\BDMenuSnap\Shots"),
            r"C:\BDMenuSnap\Shots"
        );
        assert_eq!(strip_win_verbatim_str(r"\\?\UNC\nas\Media\disc"), r"\\nas\Media\disc");
        assert_eq!(strip_win_verbatim_str(r"D:\Media\disc"), r"D:\Media\disc");
    }

    #[test]
    fn legacy_config_migrates_cleanly() {
        let legacy = r#"{
            "shots_dir": "\\\\?\\C:\\BDMenuSnap\\Shots",
            "right_click_direct": true,
            "last_dir": "D:\\Media",
            "custom_vlc": "",
            "custom_java": ""
        }"#;
        let mut cfg: AppConfig = serde_json::from_str(legacy).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.shots_dir, r"C:\BDMenuSnap\Shots");
        assert_eq!(cfg.bluray_region, "A");
        assert_eq!(cfg.disc_caching_ms, 350);
        assert_eq!(cfg.hw_decode, HwDecodeMode::Auto);
    }

    #[test]
    fn recent_list_dedups_and_caps_at_12() {
        let mut cfg = AppConfig::default();
        for i in 0..15 {
            cfg.push_recent(
                Path::new(&format!(r"D:\Media\Disc_{i}")),
                format!("Disc {i}"),
                "BD · HDMV".into(),
                false,
                1,
            );
        }
        assert_eq!(cfg.recent_discs.len(), 12);
        assert_eq!(cfg.recent_discs[0].name, "Disc 14");
        cfg.push_recent(
            Path::new(r"D:\Media\Disc_10"),
            "Disc 10 Updated".into(),
            "DVD".into(),
            false,
            1,
        );
        assert_eq!(cfg.recent_discs.len(), 12);
        assert_eq!(cfg.recent_discs[0].name, "Disc 10 Updated");
    }
}
