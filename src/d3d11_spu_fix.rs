//! VLC 3.0.x `libdirect3d11_plugin.dll` 进程内零侵入 GPU 渲染增强模块：
//!
//! 1. **HDMV IGS 多块拼接 0 切割线修复**：
//!    在无锁热路径 `ID3D11DeviceContext::RSSetViewports` (vtable slot 44) 中，将含小数坐标的
//!    独立 SPU 视口按统一半入公式对齐到像素整数边缘，彻底消除 D3D11 视口裁剪截断导致的 1px 镂空缝隙。
//!
//! 2. **实时电影级 HDR → SDR 亮度与色调映射（60fps 免重启生效）**：
//!    在同一个 `libdirect3d11_plugin.dll` IAT `GetProcAddress` 通道中拦截 `D3DCompile`，将 VLC 3.0
//!    简陋暗闷的固定参数 Hable 着色器热替换为支持 5 种算法（BT.2390 / Mobius / ACES / Reinhard / Hable）
//!    与动态目标亮度 / 源峰值（通过独立 `register(b2)` 常量缓冲实时传入）的高精度 HLSL；
//!    同时通过 `CreatePixelShader` / `PSSetShader` 实时探测当前视频流是否为 HDR10 (PQ) / HLG，
//!    为 UI 状态指示与原生 4K 截图同步映射提供精准信号。

use crate::config::HdrToneMapAlgo;
use crate::hdr_tonemap::{HdrSignalKind, HdrToneMapParams};
#[cfg(all(windows, target_pointer_width = "64"))]
use std::collections::{HashMap, HashSet};
#[cfg(all(windows, target_pointer_width = "64"))]
use std::ffi::{c_char, c_int, c_void, CStr};
use std::path::Path;
#[cfg(all(windows, target_pointer_width = "64"))]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
#[cfg(all(windows, target_pointer_width = "64"))]
use std::sync::{Mutex, OnceLock};

#[cfg(all(windows, target_pointer_width = "64"))]
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
#[cfg(all(windows, target_pointer_width = "64"))]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
#[cfg(all(windows, target_pointer_width = "64"))]
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
};
#[cfg(all(windows, target_pointer_width = "64"))]
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Direct3D 11 `D3D11_VIEWPORT` 原生布局（24 字节）。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct D3d11Viewport {
    pub top_left_x: f32,
    pub top_left_y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

/// 将含小数坐标的单个视口对齐到像素整数网格。
/// 若四项坐标本身均为整数（如主视频 `picQuad` 视口）则返回 `None`（零修改直通）。
#[inline]
pub fn snap_viewport(vp: &D3d11Viewport) -> Option<D3d11Viewport> {
    if !(vp.width > 0.0 && vp.height > 0.0) {
        return None;
    }
    if vp.top_left_x.fract() == 0.0
        && vp.top_left_y.fract() == 0.0
        && vp.width.fract() == 0.0
        && vp.height.fract() == 0.0
    {
        return None;
    }
    let x0 = (vp.top_left_x + 0.5).floor();
    let y0 = (vp.top_left_y + 0.5).floor();
    let x1 = (vp.top_left_x + vp.width + 0.5).floor();
    let y1 = (vp.top_left_y + vp.height + 0.5).floor();
    Some(D3d11Viewport {
        top_left_x: x0,
        top_left_y: y0,
        width: (x1 - x0).max(1.0),
        height: (y1 - y0).max(1.0),
        min_depth: vp.min_depth,
        max_depth: vp.max_depth,
    })
}

// ---- 全局无锁 HDR 运行参数与实时信号状态 ----

static HDR_ALGO_ID: AtomicU32 = AtomicU32::new(1); // 1 = BT.2390
static HDR_TARGET_NITS_BITS: AtomicU32 = AtomicU32::new(120.0f32.to_bits());
static HDR_SRC_PEAK_BITS: AtomicU32 = AtomicU32::new(1000.0f32.to_bits());
static HDR_SPU_TONEMAP_ENABLED: AtomicBool = AtomicBool::new(true);
static HDR_PARAMS_VERSION: AtomicU64 = AtomicU64::new(1);

/// 当前渲染的主视频流 HDR 信号类型：`0 = SDR`, `1 = HDR10 (PQ)`, `2 = HLG`
static ACTIVE_HDR_KIND: AtomicU8 = AtomicU8::new(0);
/// 当前主视频是否正处于「HDR10 (PQ) → SDR」实时映射模式（HDR 直通输出时为 `false`，避免误把 SPU 转为 SDR）
static ACTIVE_HDR_TONEMAPPING_PQ: AtomicBool = AtomicBool::new(false);

/// 更新实时 HDR 亮度映射参数（UI 滑块/菜单点击后 0ms 免重启生效）。
pub fn set_hdr_tonemap_params(params: HdrToneMapParams) {
    let algo = params.algo.id();
    let target = params.target_nits.clamp(60.0, 350.0).to_bits();
    let peak = params.source_peak.clamp(400.0, 10000.0).to_bits();
    let changed = HDR_ALGO_ID.swap(algo, Ordering::Relaxed) != algo
        || HDR_TARGET_NITS_BITS.swap(target, Ordering::Relaxed) != target
        || HDR_SRC_PEAK_BITS.swap(peak, Ordering::Relaxed) != peak;
    if changed {
        HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
    }
}

/// 切换 4K HDR10 菜单按钮 / 章节缩略图 / PGS 字幕层同步 PQ→SDR 映射开关（0ms 实时生效）。
pub fn set_hdr_spu_tonemap(enabled: bool) {
    if HDR_SPU_TONEMAP_ENABLED.swap(enabled, Ordering::Relaxed) != enabled {
        HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
    }
}

/// 读取当前 SPU / 菜单图形层 HDR 映射开关状态。
#[allow(dead_code)]
pub fn get_hdr_spu_tonemap() -> bool {
    HDR_SPU_TONEMAP_ENABLED.load(Ordering::Relaxed)
}

/// 读取当前全局 HDR 亮度映射参数。
pub fn get_hdr_tonemap_params() -> HdrToneMapParams {
    let algo = match HDR_ALGO_ID.load(Ordering::Relaxed) {
        0 => HdrToneMapAlgo::Off,
        1 => HdrToneMapAlgo::Bt2390,
        2 => HdrToneMapAlgo::Mobius,
        3 => HdrToneMapAlgo::Aces,
        4 => HdrToneMapAlgo::Reinhard,
        5 => HdrToneMapAlgo::Hable,
        _ => HdrToneMapAlgo::Bt2390,
    };
    HdrToneMapParams {
        algo,
        target_nits: f32::from_bits(HDR_TARGET_NITS_BITS.load(Ordering::Relaxed)),
        source_peak: f32::from_bits(HDR_SRC_PEAK_BITS.load(Ordering::Relaxed)),
    }
}

/// 读取当前 D3D11 正在绘制的主视频流 HDR 类型（供 UI 状态徽章与原生 4K 截图同步映射使用）。
pub fn current_hdr_kind() -> HdrSignalKind {
    HdrSignalKind::from_u8(ACTIVE_HDR_KIND.load(Ordering::Relaxed))
}

/// 在非 D3D11 平台（如 Linux 无头 WebUI）允许根据 BDMV 元数据手动标记当前 HDR 信号类型。
#[allow(dead_code)]
pub fn set_detected_hdr_kind(kind: HdrSignalKind) {
    let v = match kind {
        HdrSignalKind::Sdr => 0,
        HdrSignalKind::Hdr10Pq => 1,
        HdrSignalKind::Hlg => 2,
    };
    if ACTIVE_HDR_KIND.swap(v, Ordering::Relaxed) != v {
        HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
    }
}

/// 切换原盘或停止播放时重置实时 HDR 信号探测状态。
pub fn reset_hdr_signal() {
    let k_chg = ACTIVE_HDR_KIND.swap(0, Ordering::Relaxed) != 0;
    let t_chg = ACTIVE_HDR_TONEMAPPING_PQ.swap(false, Ordering::Relaxed);
    if k_chg || t_chg {
        HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
    }
}

/// 进程内幂等安装补丁：在 `libvlc.dll` 启动前预加载并修补 `libdirect3d11_plugin.dll` 的 IAT。
pub fn install_for_vlc_dir(vlc_dir: &Path) {
    #[cfg(all(windows, target_pointer_width = "64"))]
    {
        imp::install_for_vlc_dir_x64(vlc_dir);
    }
    #[cfg(not(all(windows, target_pointer_width = "64")))]
    {
        let _ = vlc_dir;
    }
}

/// GPU 离屏按片源原始分辨率渲染捕获的完整合成帧（含视频 + 全部 HDMV / BD-J / PGS 叠加层）。
#[derive(Debug)]
pub struct NativeCapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub hdr_mapped: bool,
}

/// 根据片源编码尺寸与当前 D3D11 主视频视口宽高比计算无损原始分辨率目标画布：
/// - 方形像素蓝光（1920×1080 / 3840×2160 / 1280×720 等）严格保持原片像素尺寸；
/// - 非方形像素变形宽银幕（如 DVD 720×480 16:9 / 4:3）保持不降采样并按显示宽高比矫正。
pub fn resolve_native_capture_size(req_size: (u32, u32), pic_vp: D3d11Viewport) -> (u32, u32) {
    let vp_w = pic_vp.width.max(1.0) as f64;
    let vp_h = pic_vp.height.max(1.0) as f64;
    let vp_ar = vp_w / vp_h;

    let (w, h) = if req_size.0 >= 16 && req_size.1 >= 16 {
        let req_ar = req_size.0 as f64 / req_size.1 as f64;
        if (req_ar - vp_ar).abs() / req_ar.max(0.01) <= 0.03 {
            req_size
        } else if vp_ar > req_ar {
            let corr_w = ((req_size.1 as f64 * vp_ar).round() as u32).max(req_size.0);
            ((corr_w + 1) & !1, req_size.1)
        } else {
            let corr_h = ((req_size.0 as f64 / vp_ar).round() as u32).max(req_size.1);
            (req_size.0, (corr_h + 1) & !1)
        }
    } else if pic_vp.width >= 16.0 && pic_vp.height >= 16.0 {
        (pic_vp.width.round() as u32, pic_vp.height.round() as u32)
    } else {
        (1920, 1080)
    };
    (w.clamp(16, 7680), h.clamp(16, 4320))
}

/// 将屏幕视口坐标中的 SPU 区域精确映射回原生分辨率目标画布（保持统一半入对齐，0 切割线）。
#[inline]
pub fn map_spu_viewport_to_native(
    spu_vp: D3d11Viewport,
    pic_vp: D3d11Viewport,
    target_w: u32,
    target_h: u32,
) -> D3d11Viewport {
    let sx = target_w as f32 / pic_vp.width.max(1.0);
    let sy = target_h as f32 / pic_vp.height.max(1.0);
    let x0 = ((spu_vp.top_left_x - pic_vp.top_left_x) * sx + 0.5).floor();
    let y0 = ((spu_vp.top_left_y - pic_vp.top_left_y) * sy + 0.5).floor();
    let x1 = ((spu_vp.top_left_x + spu_vp.width - pic_vp.top_left_x) * sx + 0.5).floor();
    let y1 = ((spu_vp.top_left_y + spu_vp.height - pic_vp.top_left_y) * sy + 0.5).floor();
    D3d11Viewport {
        top_left_x: x0,
        top_left_y: y0,
        width: (x1 - x0).max(1.0),
        height: (y1 - y0).max(1.0),
        min_depth: spu_vp.min_depth,
        max_depth: spu_vp.max_depth,
    }
}

/// 通过 D3D11 GPU 离屏渲染捕获当前帧的完整片源原始分辨率合成画面（含视频 + 菜单/字幕图层 + 实时 HDR 映射）。
/// 不受窗口缩放尺寸、侧边栏挤压或显示器物理分辨率限制（1080p 屏幕也可无损直出 3840×2160 真 4K 菜单截图）。
pub fn capture_d3d11_native_rgba(
    video_size: (u32, u32),
    timeout: std::time::Duration,
) -> Result<NativeCapturedFrame, String> {
    #[cfg(all(windows, target_pointer_width = "64"))]
    {
        imp::capture_d3d11_native_rgba_x64(video_size, timeout)
    }
    #[cfg(not(all(windows, target_pointer_width = "64")))]
    {
        let _ = (video_size, timeout);
        Err("当前平台不支持 D3D11 离屏捕获".to_string())
    }
}

/// 生成注入到 VLC HDR → SDR Pixel Shader 的 HLSL 代码片段。
/// 使用 `register(b2)` 动态参数，支持 0 重启切换全部 5 种算法 + 任意目标亮度 + 源峰值 + 原生回退。
pub fn rewrite_vlc_hdr_hlsl(src: &str) -> Option<String> {
    if !src.contains("HABLE_DIV") {
        return None;
    }
    let is_pq = src.contains("ST2084_m1");
    let is_hlg = src.contains("inverse_HLG(rgb.");
    if !(is_pq || is_hlg) {
        return None;
    }
    let start_idx = src.find("rgb = sourceToLinear(rgb);")?;
    let end_anchor = "rgb = linearToDisplay(rgb);";
    let end_rel = src[start_idx..].find(end_anchor)?;
    let end_idx = start_idx + end_rel + end_anchor.len();
    if !src.contains("float4 main(") {
        return None;
    }

    const HDR_INJECT_HLSL: &str = r#"
cbuffer BDMS_HDR_PARAMS : register(b2)
{
    float4 BdmsParams; // x=algo(0..5), y=target_nits, z=src_peak_nits, w=reserved
};

inline float bdms_pq_oetf(float nits) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float y = pow(saturate(nits / 10000.0), m1);
    return pow((c1 + c2 * y) / (1.0 + c3 * y), m2);
}

inline float bdms_pq_eotf(float e) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float p = pow(saturate(e), 1.0 / m2);
    return pow(max(p - c1, 0.0) / max(c2 - c3 * p, 1e-6), 1.0 / m1) * 10000.0;
}

inline float bdms_hable1(float x) {
    const float A = 0.15, B = 0.50, C = 0.10, D = 0.20, E = 0.02, F = 0.30;
    return ((x * (A * x + C * B) + D * E) / (x * (A * x + B) + D * F)) - E / F;
}

inline float bdms_aces1(float x) {
    return saturate((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14));
}

inline float3 bdms_srgb_oetf(float3 lin) {
    lin = saturate(lin);
    float3 lo = lin * 12.92;
    float3 hi = 1.055 * pow(max(lin, 1e-7), 1.0 / 2.4) - 0.055;
    return lerp(lo, hi, step(0.0031308, lin));
}

inline float4 bdms_hdr_pipeline(float4 lin_nits) {
    float algo = BdmsParams.x;
    // algo < 0.5 时直通 VLC 原生 Hable 管线（支持 0ms 秒切对比）
    if (algo < 0.5) {
        float4 t = transformPrimaries(lin_nits);
        t = toneMapping(t);
        return linearToDisplay(t);
    }

    float dst_peak = clamp(BdmsParams.y > 1.0 ? BdmsParams.y : 120.0, 60.0, 350.0);
    float src_peak = clamp(BdmsParams.z > 100.0 ? BdmsParams.z : 1000.0, dst_peak + 50.0, 10000.0);

    float3 c = max(lin_nits.rgb, 0.0);
    float luma = dot(c, float3(0.2627, 0.6780, 0.0593));
    float maxc = max(c.r, max(c.g, c.b));
    float sig = max(lerp(luma, maxc, 0.25), 1e-6);

    float ratio = 1.0 / dst_peak;
    if (algo < 1.5) {
        // 1: ITU-R BT.2390 EETF
        float lw = max(bdms_pq_oetf(src_peak), 1e-5);
        float max_lum = clamp(bdms_pq_oetf(dst_peak) / lw, 0.05, 0.999);
        float ks = clamp(1.5 * max_lum - 0.5, 0.0, 0.99);
        float e1 = saturate(bdms_pq_oetf(sig) / lw);
        float e2 = e1;
        if (e1 >= ks) {
            float t = saturate((e1 - ks) / max(1.0 - ks, 1e-5));
            float t2 = t * t;
            float t3 = t2 * t;
            e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * ks
               + (t3 - 2.0 * t2 + t) * (1.0 - ks)
               + (-2.0 * t3 + 3.0 * t2) * max_lum;
        }
        float mapped_sig = bdms_pq_eotf(e2 * lw);
        ratio = mapped_sig / (sig * dst_peak);
    } else if (algo < 2.5) {
        // 2: Mobius
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        const float j = 0.30;
        float mapped = x;
        if (x > j) {
            float a = -j * j * (peak - 1.0) / (j * j - 2.0 * j + peak);
            float b_c = (j * j - 2.0 * j * peak + peak) / max(peak - 1.0, 1e-4);
            float m = (b_c * b_c + 2.0 * b_c * j + j * j) / max(b_c - a, 1e-4);
            mapped = m * (x + a) / max(x + b_c, 1e-4);
        }
        ratio = mapped / sig;
    } else if (algo < 3.5) {
        // 3: ACES Filmic
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        float white = max(bdms_aces1(peak * 0.8), 1e-4);
        float mapped = bdms_aces1(x * 0.8) / white;
        ratio = mapped / sig;
    } else if (algo < 4.5) {
        // 4: Reinhard
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        float mapped = x * (1.0 + x / (peak * peak)) / (1.0 + x);
        ratio = mapped / sig;
    } else {
        // 5: Hable (Uncharted 2 standard exposure bias 2.0, normalized to dst_peak)
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        float white = max(bdms_hable1(peak * 2.0), 1e-4);
        float mapped = max(bdms_hable1(x * 2.0) / white, 0.0);
        ratio = mapped / sig;
    }

    float3 m_src = c * ratio;
    float luma_m = dot(m_src, float3(0.2627, 0.6780, 0.0593));
    // 复用 VLC 预计算的源色域 -> BT.709 矩阵，自动兼容 BT.2020 / DCI-P3，并沿亮度轴柔和色域去饱和
    float3 c709 = mul(float4(m_src, 0.0), Primaries).rgb;
    float min_c = min(c709.r, min(c709.g, c709.b));
    if (min_c < 0.0 && luma_m > 1e-5) {
        float t = saturate(luma_m / (luma_m - min_c));
        c709 = lerp(float3(luma_m, luma_m, luma_m), c709, t);
    }
    return float4(bdms_srgb_oetf(c709), 0.0);
}
"#;

    let mut replaced = String::with_capacity(src.len() + HDR_INJECT_HLSL.len() + 64);
    replaced.push_str(&src[..start_idx]);
    replaced.push_str("rgb = sourceToLinear(rgb);\n    rgb = bdms_hdr_pipeline(rgb);");
    replaced.push_str(&src[end_idx..]);
    let patched = replaced.replacen("float4 main(", &format!("{HDR_INJECT_HLSL}\nfloat4 main("), 1);
    Some(patched)
}

/// 生成注入到 VLC SPU RGBA/BGRA Pixel Shader（BD-J 菜单按钮、章节缩略图、HDMV IGS、PGS 字幕）的 HLSL 代码。
///
/// UHD BD-ROM 3.0 商业蓝光的图形平面默认采用 **ST.2084 PQ + BT.2020** 编码（常见图形峰值 203–400 nits），
/// 而 VLC 3.0 会将其按 SDR RGBA 原样叠加到已转 SDR 的画面上导致按钮灰暗、章节缩略图发蒙欠饱和。
/// 本着色器通过 `register(b2)` 的 `BdmsParams.w` 实时受控：
/// - 仅当主视频正在渲染 HDR10 (PQ) 且开启图形层映射且 `algo != Off` 时激活；
/// - 普通 SDR 蓝光 / DVD / SDR 花絮下 `BdmsParams.w == 0`，零改动原样直通。
pub fn rewrite_vlc_spu_hlsl(src: &str) -> Option<String> {
    // 排除多平面 YUV 主视频、已含 HDR 转换的主视频、以及无 Alpha 的单平面 YUV (AYUV/YUY2)
    if src.contains("shaderTexture[1]")
        || src.contains("ST2084_m1")
        || src.contains("inverse_HLG(rgb.")
        || src.contains("HABLE_DIV")
        || src.contains("sample.a  = 1")
        || src.contains("sample.a = 1")
    {
        return None;
    }
    if !src.contains("shaderTexture[0].Sample") {
        return None;
    }
    let start_idx = src.find("rgb = sourceToLinear(rgb);")?;
    let end_anchor = "rgb = linearToDisplay(rgb);";
    let end_rel = src[start_idx..].find(end_anchor)?;
    let end_idx = start_idx + end_rel + end_anchor.len();
    if !src.contains("float4 main(") {
        return None;
    }

    const SPU_INJECT_HLSL: &str = r#"
cbuffer BDMS_HDR_PARAMS : register(b2)
{
    float4 BdmsParams; // x=algo(0..5), y=target_nits, z=src_peak_nits, w=spu_pq_enable(0/1)
};

inline float bdms_spu_pq_oetf(float nits) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float y = pow(saturate(nits / 10000.0), m1);
    return pow((c1 + c2 * y) / (1.0 + c3 * y), m2);
}

inline float bdms_spu_pq_eotf1(float e) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float p = pow(saturate(e), 1.0 / m2);
    return pow(max(p - c1, 0.0) / max(c2 - c3 * p, 1e-6), 1.0 / m1) * 10000.0;
}

inline float3 bdms_spu_pq_eotf3(float3 e) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float3 p = pow(saturate(e), 1.0 / m2);
    return pow(max(p - c1, 0.0) / max(c2 - c3 * p, 1e-6), 1.0 / m1) * 10000.0;
}

inline float bdms_spu_hable1(float x) {
    const float A = 0.15, B = 0.50, C = 0.10, D = 0.20, E = 0.02, F = 0.30;
    return ((x * (A * x + C * B) + D * E) / (x * (A * x + B) + D * F)) - E / F;
}

inline float bdms_spu_aces1(float x) {
    return saturate((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14));
}

inline float3 bdms_spu_srgb_oetf(float3 lin) {
    lin = saturate(lin);
    float3 lo = lin * 12.92;
    float3 hi = 1.055 * pow(max(lin, 1e-7), 1.0 / 2.4) - 0.055;
    return lerp(lo, hi, step(0.0031308, lin));
}

inline float4 bdms_spu_hdr_pipeline(float4 rgb_in) {
    float algo = BdmsParams.x;
    if (BdmsParams.w < 0.5 || algo < 0.5) {
        float4 t = transformPrimaries(rgb_in);
        t = toneMapping(t);
        return linearToDisplay(t);
    }

    // 商业 UHD BD-J/IGS/PGS 图形平面常见参考白为 203–400 nits (如索尼/环球统一 400 nits = PQ 166/255)。
    // 按用户目标亮度温和联动缩放图形参考白（默认 120 nits -> 300 nits，滚降基准 480 nits），
    // 兼顾 400 nits 章节缩略图高光层次不死白与 203 nits 按钮/字幕文字清晰洁白。
    float user_dst = clamp(BdmsParams.y > 1.0 ? BdmsParams.y : 120.0, 60.0, 350.0);
    float dst_peak = clamp(user_dst * 2.5, 200.0, 420.0);
    float src_peak = max(dst_peak + 160.0, 480.0);

    float3 c = max(bdms_spu_pq_eotf3(rgb_in.rgb), 0.0);
    float luma = dot(c, float3(0.2627, 0.6780, 0.0593));
    float maxc = max(c.r, max(c.g, c.b));
    float sig = max(lerp(luma, maxc, 0.25), 1e-6);

    float ratio = 1.0 / dst_peak;
    if (algo < 1.5) {
        // 1: ITU-R BT.2390 EETF
        float lw = max(bdms_spu_pq_oetf(src_peak), 1e-5);
        float max_lum = clamp(bdms_spu_pq_oetf(dst_peak) / lw, 0.05, 0.999);
        float ks = clamp(1.5 * max_lum - 0.5, 0.0, 0.99);
        float e1 = saturate(bdms_spu_pq_oetf(sig) / lw);
        float e2 = e1;
        if (e1 >= ks) {
            float t = saturate((e1 - ks) / max(1.0 - ks, 1e-5));
            float t2 = t * t;
            float t3 = t2 * t;
            e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * ks
               + (t3 - 2.0 * t2 + t) * (1.0 - ks)
               + (-2.0 * t3 + 3.0 * t2) * max_lum;
        }
        float mapped_sig = bdms_spu_pq_eotf1(e2 * lw);
        ratio = mapped_sig / (sig * dst_peak);
    } else if (algo < 2.5) {
        // 2: Mobius
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        const float j = 0.30;
        float mapped = x;
        if (x > j) {
            float a = -j * j * (peak - 1.0) / (j * j - 2.0 * j + peak);
            float b_c = (j * j - 2.0 * j * peak + peak) / max(peak - 1.0, 1e-4);
            float m = (b_c * b_c + 2.0 * b_c * j + j * j) / max(b_c - a, 1e-4);
            mapped = m * (x + a) / max(x + b_c, 1e-4);
        }
        ratio = mapped / sig;
    } else if (algo < 3.5) {
        // 3: ACES Filmic
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        float white = max(bdms_spu_aces1(peak * 0.8), 1e-4);
        float mapped = bdms_spu_aces1(x * 0.8) / white;
        ratio = mapped / sig;
    } else if (algo < 4.5) {
        // 4: Reinhard
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        float mapped = x * (1.0 + x / (peak * peak)) / (1.0 + x);
        ratio = mapped / sig;
    } else {
        // 5: Hable
        float x = sig / dst_peak;
        float peak = max(src_peak / dst_peak, 1.2);
        float white = max(bdms_spu_hable1(peak * 2.0), 1e-4);
        float mapped = max(bdms_spu_hable1(x * 2.0) / white, 0.0);
        ratio = mapped / sig;
    }

    float3 m_src = c * ratio;
    float luma_m = dot(m_src, float3(0.2627, 0.6780, 0.0593));
    // 标准 ITU-R BT.2020 -> BT.709 线性色域转换矩阵（显式行点积零转置歧义）
    float3 c709 = float3(
        dot(m_src, float3( 1.6604910, -0.5876411, -0.0728499)),
        dot(m_src, float3(-0.1245505,  1.1328999, -0.0083494)),
        dot(m_src, float3(-0.0181508, -0.1005789,  1.1187297))
    );
    float min_c = min(c709.r, min(c709.g, c709.b));
    if (min_c < 0.0 && luma_m > 1e-5) {
        float t = saturate(luma_m / (luma_m - min_c));
        c709 = lerp(float3(luma_m, luma_m, luma_m), c709, t);
    }
    return float4(bdms_spu_srgb_oetf(c709), 0.0);
}
"#;

    let mut replaced = String::with_capacity(src.len() + SPU_INJECT_HLSL.len() + 64);
    replaced.push_str(&src[..start_idx]);
    replaced.push_str("rgb = sourceToLinear(rgb);\n    rgb = bdms_spu_hdr_pipeline(rgb);");
    replaced.push_str(&src[end_idx..]);
    let patched = replaced.replacen("float4 main(", &format!("{SPU_INJECT_HLSL}\nfloat4 main("), 1);
    Some(patched)
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod imp {
    use super::*;

    /// `IID_ID3D10Multithread = {9B7E4E00-342C-4106-A19F-4F2704F689F0}`（小端 16 字节）。
    const IID_ID3D10_MULTITHREAD: [u8; 16] = [
        0x00, 0x4E, 0x7E, 0x9B, 0x2C, 0x34, 0x06, 0x41, 0xA1, 0x9F, 0x4F, 0x27, 0x04, 0xF6, 0x89,
        0xF0,
    ];
    /// `IID_ID3D11Device = {DB6F6DDB-AC77-4E88-8253-819DF9BBF140}`（小端 16 字节）。
    const IID_ID3D11_DEVICE: [u8; 16] = [
        0xDB, 0x6D, 0x6F, 0xDB, 0x77, 0xAC, 0x88, 0x4E, 0x82, 0x53, 0x81, 0x9D, 0xF9, 0xBB, 0xF1,
        0x40,
    ];
    /// `IID_ID3D11DeviceContext = {C0BFA96C-E089-44FB-8EAF-26F8796190DA}`（小端 16 字节）。
    const IID_ID3D11_DEVICE_CONTEXT: [u8; 16] = [
        0x6C, 0xA9, 0xBF, 0xC0, 0x89, 0xE0, 0xFB, 0x44, 0x8E, 0xAF, 0x26, 0xF8, 0x79, 0x61, 0x90,
        0xDA,
    ];

    // COM vtable 索引（经 Windows 11 SDK d3d11.h 精确核验，x64 标准 ABI）
    const QUERY_INTERFACE_SLOT: usize = 0;
    const IUNKNOWN_RELEASE_SLOT: usize = 2;
    const DEV_CREATE_BUFFER_SLOT: usize = 3;
    const DEV_CREATE_TEXTURE2D_SLOT: usize = 5;
    const DEV_CREATE_RTV_SLOT: usize = 9;
    const DEV_CREATE_PIXEL_SHADER_SLOT: usize = 15;
    const CTX_GET_DEVICE_SLOT: usize = 3;
    const CTX_PS_SET_SHADER_SLOT: usize = 9;
    const CTX_DRAW_INDEXED_SLOT: usize = 12;
    const CTX_MAP_SLOT: usize = 14;
    const CTX_UNMAP_SLOT: usize = 15;
    const CTX_PS_SET_CONSTANT_BUFFERS_SLOT: usize = 16;
    const CTX_OM_SET_RENDER_TARGETS_SLOT: usize = 33;
    const CTX_RS_SET_VIEWPORTS_SLOT: usize = 44;
    const CTX_COPY_RESOURCE_SLOT: usize = 47;
    const CTX_CLEAR_RTV_SLOT: usize = 50;
    const CTX_OM_GET_RENDER_TARGETS_SLOT: usize = 89;
    const CTX_RS_GET_VIEWPORTS_SLOT: usize = 95;
    const MT_SET_PROTECTED_SLOT: usize = 5;
    const BLOB_GET_PTR_SLOT: usize = 3;
    const BLOB_GET_SIZE_SLOT: usize = 4;

    const D3D11_USAGE_DEFAULT: u32 = 0;
    const D3D11_USAGE_DYNAMIC: u32 = 2;
    const D3D11_USAGE_STAGING: u32 = 3;
    const D3D11_BIND_CONSTANT_BUFFER: u32 = 4;
    const D3D11_BIND_RENDER_TARGET: u32 = 0x20;
    const D3D11_CPU_ACCESS_WRITE: u32 = 0x10000;
    const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
    const D3D11_MAP_READ: u32 = 1;
    const D3D11_MAP_WRITE_DISCARD: u32 = 4;
    const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;

    /// Pixel Shader 分类编码（用于无锁 `PS_TABLE`）
    const PS_TAG_SDR_VIDEO: u8 = 1;
    const PS_TAG_HDR_PQ_INJECTED: u8 = 2;
    const PS_TAG_HDR_HLG_INJECTED: u8 = 3;
    const PS_TAG_HDR_PQ_PASSTHRU: u8 = 4;
    const PS_TAG_HDR_HLG_PASSTHRU: u8 = 5;
    const PS_TAG_SPU_INJECTED: u8 = 6;
    const PS_TAG_SPU_GENERIC: u8 = 7;

    #[inline]
    fn is_video_ps_tag(tag: u8) -> bool {
        matches!(
            tag,
            PS_TAG_SDR_VIDEO
                | PS_TAG_HDR_PQ_INJECTED
                | PS_TAG_HDR_HLG_INJECTED
                | PS_TAG_HDR_PQ_PASSTHRU
                | PS_TAG_HDR_HLG_PASSTHRU
        )
    }

    #[inline]
    fn is_spu_ps_tag(tag: u8) -> bool {
        matches!(tag, PS_TAG_SPU_INJECTED | PS_TAG_SPU_GENERIC)
    }

    #[repr(C)]
    struct DxgiSampleDesc {
        count: u32,
        quality: u32,
    }

    #[repr(C)]
    struct D3d11Texture2dDesc {
        width: u32,
        height: u32,
        mip_levels: u32,
        array_size: u32,
        format: u32,
        sample_desc: DxgiSampleDesc,
        usage: u32,
        bind_flags: u32,
        cpu_access_flags: u32,
        misc_flags: u32,
    }

    #[repr(C)]
    struct D3d11BufferDesc {
        byte_width: u32,
        usage: u32,
        bind_flags: u32,
        cpu_access_flags: u32,
        misc_flags: u32,
        structure_byte_stride: u32,
    }

    #[repr(C)]
    struct D3d11SubresourceData {
        p_sys_mem: *const c_void,
        sys_mem_pitch: u32,
        sys_mem_slice_pitch: u32,
    }

    #[repr(C)]
    struct D3d11MappedSubresource {
        p_data: *mut c_void,
        row_pitch: u32,
        depth_pitch: u32,
    }

    type FnGetProcAddress = unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void;
    type FnD3d11CreateDevice = unsafe extern "system" fn(
        *mut c_void,
        u32,
        *mut c_void,
        u32,
        *const u32,
        u32,
        u32,
        *mut *mut c_void,
        *mut u32,
        *mut *mut c_void,
    ) -> i32;
    type FnD3dCompile = unsafe extern "system" fn(
        *const c_void,
        usize,
        *const c_char,
        *const c_void,
        *const c_void,
        *const c_char,
        *const c_char,
        u32,
        u32,
        *mut *mut c_void,
        *mut *mut c_void,
    ) -> i32;
    type FnCreateBuffer = unsafe extern "system" fn(
        *mut c_void,
        *const D3d11BufferDesc,
        *const D3d11SubresourceData,
        *mut *mut c_void,
    ) -> i32;
    type FnCreatePixelShader = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        usize,
        *mut c_void,
        *mut *mut c_void,
    ) -> i32;
    type FnRsSetViewports = unsafe extern "system" fn(*mut c_void, u32, *const D3d11Viewport);
    type FnPsSetShader =
        unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32);
    type FnMap = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        u32,
        u32,
        *mut D3d11MappedSubresource,
    ) -> i32;
    type FnUnmap = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
    type FnPsSetConstantBuffers =
        unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
    type FnQueryInterface =
        unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> i32;
    type FnSetMultithreadProtected = unsafe extern "system" fn(*mut c_void, c_int) -> c_int;
    type FnBlobGetPtr = unsafe extern "system" fn(*mut c_void) -> *const c_void;
    type FnBlobGetSize = unsafe extern "system" fn(*mut c_void) -> usize;
    type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;
    type FnGetDevice = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
    type FnCreateTexture2D = unsafe extern "system" fn(
        *mut c_void,
        *const D3d11Texture2dDesc,
        *const D3d11SubresourceData,
        *mut *mut c_void,
    ) -> i32;
    type FnCreateRtv = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const c_void,
        *mut *mut c_void,
    ) -> i32;
    type FnDrawIndexed = unsafe extern "system" fn(*mut c_void, u32, u32, i32);
    type FnOmSetRenderTargets =
        unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
    type FnOmGetRenderTargets =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void);
    type FnRsGetViewports = unsafe extern "system" fn(*mut c_void, *mut u32, *mut D3d11Viewport);
    type FnCopyResource = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);
    type FnClearRtv = unsafe extern "system" fn(*mut c_void, *mut c_void, *const [f32; 4]);

    #[inline]
    unsafe fn com_release(obj: *mut c_void) {
        if !obj.is_null() {
            let vt = *(obj as *const usize);
            if vt != 0 {
                let addr = *((vt as *const usize).add(IUNKNOWN_RELEASE_SLOT));
                if addr != 0 {
                    let f: FnRelease = std::mem::transmute(addr);
                    f(obj);
                }
            }
        }
    }

    // ---- 离屏原生分辨率合成捕获状态（仅在按下截图瞬间激活，平时单次原子读 0 开销）----
    const CAP_IDLE: u8 = 0;
    const CAP_ARMED: u8 = 1;
    const CAP_RECORDING: u8 = 2;

    static CAPTURE_STAGE: AtomicU8 = AtomicU8::new(CAP_IDLE);

    struct NativeCaptureSession {
        req_size: (u32, u32),
        target_w: u32,
        target_h: u32,
        hdr_mapped: bool,
        rec_ctx: usize,
        rec_pic_vp: D3d11Viewport,
        rt_tex: usize,
        rtv: usize,
        staging_tex: usize,
        tx: Option<std::sync::mpsc::Sender<Result<NativeCapturedFrame, String>>>,
    }

    impl NativeCaptureSession {
        fn new() -> Self {
            Self {
                req_size: (0, 0),
                target_w: 0,
                target_h: 0,
                hdr_mapped: false,
                rec_ctx: 0,
                rec_pic_vp: D3d11Viewport {
                    top_left_x: 0.0,
                    top_left_y: 0.0,
                    width: 0.0,
                    height: 0.0,
                    min_depth: 0.0,
                    max_depth: 1.0,
                },
                rt_tex: 0,
                rtv: 0,
                staging_tex: 0,
                tx: None,
            }
        }

        unsafe fn release_gpu_resources(&mut self) {
            if self.rtv != 0 {
                com_release(self.rtv as *mut c_void);
                self.rtv = 0;
            }
            if self.rt_tex != 0 {
                com_release(self.rt_tex as *mut c_void);
                self.rt_tex = 0;
            }
            if self.staging_tex != 0 {
                com_release(self.staging_tex as *mut c_void);
                self.staging_tex = 0;
            }
            self.rec_ctx = 0;
        }
    }

    fn capture_session() -> &'static Mutex<NativeCaptureSession> {
        static CELL: OnceLock<Mutex<NativeCaptureSession>> = OnceLock::new();
        CELL.get_or_init(|| Mutex::new(NativeCaptureSession::new()))
    }

    fn capture_call_lock() -> &'static Mutex<()> {
        static CELL: OnceLock<Mutex<()>> = OnceLock::new();
        CELL.get_or_init(|| Mutex::new(()))
    }

    // ---- 无锁热路径表 1：ID3D11DeviceContext* -> vtable 原始函数与当前渲染帧状态 ----
    const CTX_SLOTS: usize = 32;
    struct CtxEntry {
        ctx_ptr: AtomicUsize,
        vt: AtomicUsize,
        orig_rs: AtomicUsize,
        orig_ps_set: AtomicUsize,
        orig_draw_indexed: AtomicUsize,
        orig_clear_rtv: AtomicUsize,
        hdr_cb: AtomicUsize,
        cb_ver: AtomicU64,
        last_ps_tag: AtomicU8,
        vp_x_bits: AtomicU32,
        vp_y_bits: AtomicU32,
        vp_w_bits: AtomicU32,
        vp_h_bits: AtomicU32,
    }
    impl CtxEntry {
        const fn new() -> Self {
            Self {
                ctx_ptr: AtomicUsize::new(0),
                vt: AtomicUsize::new(0),
                orig_rs: AtomicUsize::new(0),
                orig_ps_set: AtomicUsize::new(0),
                orig_draw_indexed: AtomicUsize::new(0),
                orig_clear_rtv: AtomicUsize::new(0),
                hdr_cb: AtomicUsize::new(0),
                cb_ver: AtomicU64::new(0),
                last_ps_tag: AtomicU8::new(0),
                vp_x_bits: AtomicU32::new(0),
                vp_y_bits: AtomicU32::new(0),
                vp_w_bits: AtomicU32::new(0),
                vp_h_bits: AtomicU32::new(0),
            }
        }

        #[inline]
        fn store_vp(&self, vp: &D3d11Viewport) {
            self.vp_x_bits.store(vp.top_left_x.to_bits(), Ordering::Relaxed);
            self.vp_y_bits.store(vp.top_left_y.to_bits(), Ordering::Relaxed);
            self.vp_w_bits.store(vp.width.to_bits(), Ordering::Relaxed);
            self.vp_h_bits.store(vp.height.to_bits(), Ordering::Relaxed);
        }

        #[inline]
        fn load_vp(&self) -> D3d11Viewport {
            D3d11Viewport {
                top_left_x: f32::from_bits(self.vp_x_bits.load(Ordering::Relaxed)),
                top_left_y: f32::from_bits(self.vp_y_bits.load(Ordering::Relaxed)),
                width: f32::from_bits(self.vp_w_bits.load(Ordering::Relaxed)),
                height: f32::from_bits(self.vp_h_bits.load(Ordering::Relaxed)),
                min_depth: 0.0,
                max_depth: 1.0,
            }
        }
    }
    static CTX_TABLE: [CtxEntry; CTX_SLOTS] = [const { CtxEntry::new() }; CTX_SLOTS];
    static CTX_NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);

    // ---- 无锁热路径表 2：ID3D11PixelShader* -> PS_TAG_* ----
    const PS_SLOTS: usize = 64;
    struct PsEntry {
        ps_ptr: AtomicUsize,
        tag: AtomicU8,
    }
    impl PsEntry {
        const fn new() -> Self {
            Self {
                ps_ptr: AtomicUsize::new(0),
                tag: AtomicU8::new(0),
            }
        }
    }
    static PS_TABLE: [PsEntry; PS_SLOTS] = [const { PsEntry::new() }; PS_SLOTS];
    static PS_NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);

    static ORIG_GET_PROC: AtomicUsize = AtomicUsize::new(0);
    static ORIG_CREATE_DEVICE: AtomicUsize = AtomicUsize::new(0);
    static ORIG_D3D_COMPILE: AtomicUsize = AtomicUsize::new(0);
    static ORIG_SPU_RENDER_TRAMP: AtomicUsize = AtomicUsize::new(0);

    /// VLC 3.0 `video_format_t` 前 7 个 u32 字段布局（精确匹配 `vlc_es.h`）
    #[repr(C)]
    struct VlcVideoFormatHead {
        i_chroma: u32,
        i_width: u32,
        i_height: u32,
        i_x_offset: u32,
        i_y_offset: u32,
        i_visible_width: u32,
        i_visible_height: u32,
    }

    type FnSpuRender = unsafe extern "C" fn(
        *mut c_void,
        *const u32,
        *const VlcVideoFormatHead,
        *const VlcVideoFormatHead,
        i64,
        i64,
        c_int,
    ) -> *mut c_void;

    /// 热路径：`libvlccore.dll!spu_Render` 代理。
    /// 彻底修复 2K/4K 高分屏下 `video_output.c` L1022 触发 CPU 定点缩放 (`SCALE_UNIT=1000`)
    /// 将多块拼接 HDMV IGS 撕开 1px 裂隙的根因：当使用 GPU 硬件 SPU 叠加 (`p_chroma_list != NULL`)
    /// 且目标窗口面积大于片源面积时，保持 1:1 原生分辨率送入 GPU，再由 `RSSetViewports` 整数边缘对齐完美放大。
    unsafe extern "C" fn hooked_spu_render(
        p_spu: *mut c_void,
        p_chroma_list: *const u32,
        mut p_fmt_dst: *const VlcVideoFormatHead,
        p_fmt_src: *const VlcVideoFormatHead,
        render_subtitle_date: i64,
        render_osd_date: i64,
        ignore_osd: c_int,
    ) -> *mut c_void {
        if !p_chroma_list.is_null() && !p_fmt_dst.is_null() && !p_fmt_src.is_null() {
            let dst = &*p_fmt_dst;
            let src = &*p_fmt_src;
            let dst_area = (dst.i_visible_width as u64).saturating_mul(dst.i_visible_height as u64);
            let src_area = (src.i_visible_width as u64).saturating_mul(src.i_visible_height as u64);
            // 1) 高分屏放大防裂隙；2) HD/FHD/UHD 蓝光小窗播放也始终保留 1:1 原始 SPU 纹理，
            //    避免 VLC CPU 定点缩放把 1080p/4K 菜单按钮缩糊，保证离屏原生分辨率截图像素级锐利。
            if src_area > 0 && (dst_area > src_area || src_area >= 1280 * 720) {
                p_fmt_dst = p_fmt_src;
            }
        }
        let tramp = ORIG_SPU_RENDER_TRAMP.load(Ordering::Acquire);
        if tramp == 0 {
            return std::ptr::null_mut();
        }
        let orig: FnSpuRender = std::mem::transmute(tramp);
        orig(
            p_spu,
            p_chroma_list,
            p_fmt_dst,
            p_fmt_src,
            render_subtitle_date,
            render_osd_date,
            ignore_osd,
        )
    }

    /// 幂等挂载 `libvlccore.dll!spu_Render` 15 字节精确跳板（带严格指令前缀校验，版本不符安全跳过）。
    unsafe fn install_spu_render_fix_x64(vlc_dir: &Path) {
        if ORIG_SPU_RENDER_TRAMP.load(Ordering::Acquire) != 0 {
            return;
        }
        let core_path = vlc_dir.join("libvlccore.dll");
        if !core_path.is_file() {
            return;
        }
        let mut wide: Vec<u16> = core_path.to_string_lossy().encode_utf16().collect();
        wide.push(0);
        let hmod = LoadLibraryW(wide.as_ptr());
        if hmod.is_null() {
            return;
        }
        let Some(spu_sym) = GetProcAddress(hmod, b"spu_Render\0".as_ptr()) else {
            return;
        };
        let spu_addr = spu_sym as usize;
        // 精确校验 VLC 3.0.21 x64 `spu_Render` 前 15 字节（全为无 RIP 相对寻址的 push + mov eax, 0x13b8）
        const EXPECTED_PROLOGUE: [u8; 15] = [
            0x41, 0x57, 0x41, 0x56, 0xB8, 0xB8, 0x13, 0x00, 0x00, 0x41, 0x55, 0x41, 0x54, 0x55,
            0x57,
        ];
        let cur_bytes = std::slice::from_raw_parts(spu_addr as *const u8, 15);
        if cur_bytes != EXPECTED_PROLOGUE {
            return;
        }

        let tramp_mem = VirtualAlloc(
            std::ptr::null(),
            64,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        );
        if tramp_mem.is_null() {
            return;
        }
        let mut tramp_code = [0u8; 29];
        tramp_code[..15].copy_from_slice(&EXPECTED_PROLOGUE);
        tramp_code[15..21].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
        tramp_code[21..29].copy_from_slice(&((spu_addr + 15) as u64).to_le_bytes());
        std::ptr::copy_nonoverlapping(tramp_code.as_ptr(), tramp_mem as *mut u8, tramp_code.len());
        FlushInstructionCache(GetCurrentProcess(), tramp_mem, tramp_code.len());

        ORIG_SPU_RENDER_TRAMP.store(tramp_mem as usize, Ordering::Release);

        let hook_addr = hooked_spu_render as *const () as u64;
        let mut patch = [0u8; 15];
        patch[0..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
        patch[6..14].copy_from_slice(&hook_addr.to_le_bytes());
        patch[14] = 0x90; // nop

        let mut old_prot: u32 = 0;
        if VirtualProtect(
            spu_addr as *const c_void,
            15,
            PAGE_EXECUTE_READWRITE,
            &mut old_prot,
        ) != 0
        {
            std::ptr::copy_nonoverlapping(patch.as_ptr(), spu_addr as *mut u8, 15);
            let mut _dummy: u32 = 0;
            let _ = VirtualProtect(spu_addr as *const c_void, 15, old_prot, &mut _dummy);
            FlushInstructionCache(GetCurrentProcess(), spu_addr as *const c_void, 15);
        }
    }

    #[derive(Default)]
    struct ColdState {
        patched_modules: HashSet<usize>,
        dev_to_ctx: HashMap<usize, usize>,
        ctx_to_dev: HashMap<usize, usize>,
        ctx_to_hdr_cb: HashMap<usize, usize>,
        mt_to_ctx: HashMap<usize, usize>,
        mt_to_dev: HashMap<usize, usize>,
        orig_qi: HashMap<usize, usize>,
        orig_set_mt: HashMap<usize, usize>,
        orig_create_ps: HashMap<usize, usize>,
        orig_create_rtv: HashMap<usize, usize>,
        /// 近期编译好的字节码 (ptr, size) -> PS_TAG_*
        recent_blobs: Vec<(usize, usize, u8)>,
    }

    fn cold_state() -> &'static Mutex<ColdState> {
        static CELL: OnceLock<Mutex<ColdState>> = OnceLock::new();
        CELL.get_or_init(|| Mutex::new(ColdState::default()))
    }

    fn find_or_alloc_ctx_slot(ctx_ptr: usize, vt: usize) -> usize {
        for (i, slot) in CTX_TABLE.iter().enumerate() {
            if slot.ctx_ptr.load(Ordering::Relaxed) == ctx_ptr {
                slot.vt.store(vt, Ordering::Release);
                return i;
            }
        }
        let idx = CTX_NEXT_SLOT.fetch_add(1, Ordering::Relaxed) % CTX_SLOTS;
        CTX_TABLE[idx].cb_ver.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].hdr_cb.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].orig_rs.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].orig_ps_set.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].orig_draw_indexed.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].orig_clear_rtv.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].last_ps_tag.store(0, Ordering::Relaxed);
        CTX_TABLE[idx].vt.store(vt, Ordering::Relaxed);
        CTX_TABLE[idx].ctx_ptr.store(ctx_ptr, Ordering::Release);
        idx
    }

    #[inline]
    fn lookup_ctx_slot(ctx_ptr: usize, vt: usize) -> Option<&'static CtxEntry> {
        for slot in &CTX_TABLE {
            if slot.ctx_ptr.load(Ordering::Acquire) == ctx_ptr {
                return Some(slot);
            }
        }
        for slot in &CTX_TABLE {
            if slot.vt.load(Ordering::Acquire) == vt {
                return Some(slot);
            }
        }
        None
    }

    fn find_orig_for_shared_vt(vt: usize) -> (usize, usize, usize, usize) {
        let mut rs = 0;
        let mut ps = 0;
        let mut di = 0;
        let mut cl = 0;
        for slot in &CTX_TABLE {
            if slot.vt.load(Ordering::Acquire) == vt {
                if rs == 0 {
                    rs = slot.orig_rs.load(Ordering::Acquire);
                }
                if ps == 0 {
                    ps = slot.orig_ps_set.load(Ordering::Acquire);
                }
                if di == 0 {
                    di = slot.orig_draw_indexed.load(Ordering::Acquire);
                }
                if cl == 0 {
                    cl = slot.orig_clear_rtv.load(Ordering::Acquire);
                }
                if rs != 0 && ps != 0 && di != 0 && cl != 0 {
                    break;
                }
            }
        }
        (rs, ps, di, cl)
    }

    fn register_ps_tag(ps_ptr: usize, tag: u8) {
        if ps_ptr == 0 {
            return;
        }
        for slot in &PS_TABLE {
            if slot.ps_ptr.load(Ordering::Relaxed) == ps_ptr {
                slot.tag.store(tag, Ordering::Release);
                return;
            }
        }
        let idx = PS_NEXT_SLOT.fetch_add(1, Ordering::Relaxed) % PS_SLOTS;
        PS_TABLE[idx].tag.store(tag, Ordering::Relaxed);
        PS_TABLE[idx].ps_ptr.store(ps_ptr, Ordering::Release);
    }

    #[inline]
    fn lookup_ps_tag(ps_ptr: usize) -> u8 {
        if ps_ptr == 0 {
            return 0;
        }
        for slot in &PS_TABLE {
            if slot.ps_ptr.load(Ordering::Acquire) == ps_ptr {
                return slot.tag.load(Ordering::Acquire);
            }
        }
        0
    }

    #[inline]
    fn pack_hdr_cb_data() -> [f32; 4] {
        let algo = HDR_ALGO_ID.load(Ordering::Relaxed) as f32;
        let target = f32::from_bits(HDR_TARGET_NITS_BITS.load(Ordering::Relaxed));
        let peak = f32::from_bits(HDR_SRC_PEAK_BITS.load(Ordering::Relaxed));
        let spu_pq_on = if ACTIVE_HDR_TONEMAPPING_PQ.load(Ordering::Relaxed)
            && HDR_SPU_TONEMAP_ENABLED.load(Ordering::Relaxed)
        {
            1.0
        } else {
            0.0
        };
        [algo, target, peak, spu_pq_on]
    }

    /// 原子覆写单个指针槽位（使用 `PAGE_READWRITE`，不请求可执行写页）。
    unsafe fn patch_ptr_slot(slot_ptr: *mut usize, new_val: usize) -> bool {
        let mut old_prot: u32 = 0;
        if VirtualProtect(
            slot_ptr as *const c_void,
            std::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old_prot,
        ) == 0
        {
            return false;
        }
        std::ptr::write_unaligned(slot_ptr, new_val);
        let mut _dummy: u32 = 0;
        let _ = VirtualProtect(
            slot_ptr as *const c_void,
            std::mem::size_of::<usize>(),
            old_prot,
            &mut _dummy,
        );
        true
    }

    /// 挂钩 COM 对象 `QueryInterface` (slot 0)，兼容 Windows 11 内联 vtable 动态覆写。
    unsafe fn patch_obj_qi(obj: *mut c_void, st: &mut ColdState) {
        if obj.is_null() {
            return;
        }
        let vt = *(obj as *const usize);
        if vt == 0 {
            return;
        }
        let slot0 = (vt as *mut usize).add(QUERY_INTERFACE_SLOT);
        let cur0 = std::ptr::read_volatile(slot0);
        let hook_qi = hooked_query_interface as *const () as usize;
        if cur0 != 0 && cur0 != hook_qi {
            st.orig_qi.insert(vt, cur0);
            let _ = patch_ptr_slot(slot0, hook_qi);
        }
    }

    /// 挂钩 `ID3D11Device::CreatePixelShader` (slot 15) 与 `CreateRenderTargetView` (slot 9)，
    /// 兼容 `SetMultithreadProtected` / `CreateSwapChain` / `VideoContext` 切换内联 vtable。
    unsafe fn patch_device_create_ps(dev_ptr: *mut c_void, st: &mut ColdState) {
        if dev_ptr.is_null() {
            return;
        }
        let dev_vt = *(dev_ptr as *const usize);
        if dev_vt == 0 {
            return;
        }
        let ps_slot = (dev_vt as *mut usize).add(DEV_CREATE_PIXEL_SHADER_SLOT);
        let cur_ps = std::ptr::read_volatile(ps_slot);
        let hook_cps = hooked_create_pixel_shader as *const () as usize;
        if cur_ps != 0 && cur_ps != hook_cps {
            st.orig_create_ps.insert(dev_vt, cur_ps);
            let _ = patch_ptr_slot(ps_slot, hook_cps);
        }
        let rtv_slot = (dev_vt as *mut usize).add(DEV_CREATE_RTV_SLOT);
        let cur_rtv = std::ptr::read_volatile(rtv_slot);
        let hook_rtv = hooked_create_rtv as *const () as usize;
        if cur_rtv != 0 && cur_rtv != hook_rtv {
            st.orig_create_rtv.insert(dev_vt, cur_rtv);
            let _ = patch_ptr_slot(rtv_slot, hook_rtv);
        }
        patch_obj_qi(dev_ptr, st);
    }

    /// 挂钩单个 `ID3D11DeviceContext` 实例的 `RSSetViewports` (44) 与 `PSSetShader` (9)。
    unsafe fn patch_ctx_slots(ctx_ptr: *mut c_void, new_hdr_cb: Option<*mut c_void>) {
        if ctx_ptr.is_null() {
            return;
        }
        let vt = *(ctx_ptr as *const usize);
        if vt == 0 {
            return;
        }
        let idx = find_or_alloc_ctx_slot(ctx_ptr as usize, vt);
        if let Some(cb) = new_hdr_cb {
            if !cb.is_null() {
                CTX_TABLE[idx].hdr_cb.store(cb as usize, Ordering::Release);
                CTX_TABLE[idx].cb_ver.store(0, Ordering::Release);
            }
        }

        // 1) RSSetViewports (slot 44)
        let rs_slot = (vt as *mut usize).add(CTX_RS_SET_VIEWPORTS_SLOT);
        let cur_rs = std::ptr::read_volatile(rs_slot);
        let hook_rs = hooked_rs_set_viewports as *const () as usize;
        if cur_rs != 0 && cur_rs != hook_rs {
            CTX_TABLE[idx].orig_rs.store(cur_rs, Ordering::Release);
            let _ = patch_ptr_slot(rs_slot, hook_rs);
        } else if cur_rs == hook_rs && CTX_TABLE[idx].orig_rs.load(Ordering::Acquire) == 0 {
            let (shared_rs, _, _, _) = find_orig_for_shared_vt(vt);
            if shared_rs != 0 {
                CTX_TABLE[idx].orig_rs.store(shared_rs, Ordering::Release);
            }
        }

        // 2) PSSetShader (slot 9)
        let ps_slot = (vt as *mut usize).add(CTX_PS_SET_SHADER_SLOT);
        let cur_ps = std::ptr::read_volatile(ps_slot);
        let hook_ps = hooked_ps_set_shader as *const () as usize;
        if cur_ps != 0 && cur_ps != hook_ps {
            CTX_TABLE[idx].orig_ps_set.store(cur_ps, Ordering::Release);
            let _ = patch_ptr_slot(ps_slot, hook_ps);
        } else if cur_ps == hook_ps && CTX_TABLE[idx].orig_ps_set.load(Ordering::Acquire) == 0 {
            let (_, shared_ps, _, _) = find_orig_for_shared_vt(vt);
            if shared_ps != 0 {
                CTX_TABLE[idx].orig_ps_set.store(shared_ps, Ordering::Release);
            }
        }

        // 3) DrawIndexed (slot 12) — 按需原生分辨率离屏渲染捕获
        let di_slot = (vt as *mut usize).add(CTX_DRAW_INDEXED_SLOT);
        let cur_di = std::ptr::read_volatile(di_slot);
        let hook_di = hooked_draw_indexed as *const () as usize;
        if cur_di != 0 && cur_di != hook_di {
            CTX_TABLE[idx].orig_draw_indexed.store(cur_di, Ordering::Release);
            let _ = patch_ptr_slot(di_slot, hook_di);
        } else if cur_di == hook_di && CTX_TABLE[idx].orig_draw_indexed.load(Ordering::Acquire) == 0 {
            let (_, _, shared_di, _) = find_orig_for_shared_vt(vt);
            if shared_di != 0 {
                CTX_TABLE[idx].orig_draw_indexed.store(shared_di, Ordering::Release);
            }
        }

        // 4) ClearRenderTargetView (slot 50) — 帧边界封帧读回触发点
        let cl_slot = (vt as *mut usize).add(CTX_CLEAR_RTV_SLOT);
        let cur_cl = std::ptr::read_volatile(cl_slot);
        let hook_cl = hooked_clear_rtv as *const () as usize;
        if cur_cl != 0 && cur_cl != hook_cl {
            CTX_TABLE[idx].orig_clear_rtv.store(cur_cl, Ordering::Release);
            let _ = patch_ptr_slot(cl_slot, hook_cl);
        } else if cur_cl == hook_cl && CTX_TABLE[idx].orig_clear_rtv.load(Ordering::Acquire) == 0 {
            let (_, _, _, shared_cl) = find_orig_for_shared_vt(vt);
            if shared_cl != 0 {
                CTX_TABLE[idx].orig_clear_rtv.store(shared_cl, Ordering::Release);
            }
        }
    }

    /// 检查并重挂关联的 `ID3D11DeviceContext` 与 `ID3D11Device`（防 Windows 11 `d3d11.dll` 在
    /// `SetMultithreadProtected` / `QI(ID3D11VideoContext)` / `QI(ID3D11VideoDevice)` 时静默替换内联 vtable）。
    unsafe fn rearm_dev_and_ctx(dev_opt: Option<usize>, ctx_opt: Option<usize>, st: &mut ColdState) {
        if let Some(ctx) = ctx_opt {
            if ctx != 0 {
                let saved_cb = st.ctx_to_hdr_cb.get(&ctx).copied().map(|p| p as *mut c_void);
                patch_ctx_slots(ctx as *mut c_void, saved_cb);
                patch_obj_qi(ctx as *mut c_void, st);
            }
        }
        if let Some(dev) = dev_opt {
            if dev != 0 {
                patch_device_create_ps(dev as *mut c_void, st);
            }
        }
    }

    /// 仅在截图激活窗口期内，检查并重挂被 Windows 11 d3d11.dll 动态 fast-path 覆写的 DrawIndexed (12) / ClearRTV (50)。
    #[inline]
    unsafe fn ensure_capture_draw_hooks(vt: usize, entry: &CtxEntry) {
        let di_slot = (vt as *mut usize).add(CTX_DRAW_INDEXED_SLOT);
        let cur_di = std::ptr::read_volatile(di_slot);
        let hook_di = hooked_draw_indexed as *const () as usize;
        if cur_di != 0 && cur_di != hook_di {
            entry.orig_draw_indexed.store(cur_di, Ordering::Release);
            let _ = patch_ptr_slot(di_slot, hook_di);
        }
        let cl_slot = (vt as *mut usize).add(CTX_CLEAR_RTV_SLOT);
        let cur_cl = std::ptr::read_volatile(cl_slot);
        let hook_cl = hooked_clear_rtv as *const () as usize;
        if cur_cl != 0 && cur_cl != hook_cl {
            entry.orig_clear_rtv.store(cur_cl, Ordering::Release);
            let _ = patch_ptr_slot(cl_slot, hook_cl);
        }
    }

    /// 热路径：`ID3D11DeviceContext::RSSetViewports` 代理（100% 无锁）。
    unsafe extern "system" fn hooked_rs_set_viewports(
        this: *mut c_void,
        num_viewports: u32,
        p_viewports: *const D3d11Viewport,
    ) {
        if this.is_null() {
            return;
        }
        let vt = *(this as *const usize);
        let Some(entry) = lookup_ctx_slot(this as usize, vt) else {
            return;
        };
        let orig_addr = entry.orig_rs.load(Ordering::Acquire);
        if orig_addr == 0 {
            return;
        }
        let orig: FnRsSetViewports = std::mem::transmute(orig_addr);
        if num_viewports == 1 && !p_viewports.is_null() {
            let vp = *p_viewports;
            entry.store_vp(&vp);
            if let Some(snapped) = snap_viewport(&vp) {
                orig(this, 1, &snapped);
                if CAPTURE_STAGE.load(Ordering::Acquire) != CAP_IDLE {
                    ensure_capture_draw_hooks(vt, entry);
                }
                return;
            }
        }
        orig(this, num_viewports, p_viewports);
        if CAPTURE_STAGE.load(Ordering::Acquire) != CAP_IDLE {
            ensure_capture_draw_hooks(vt, entry);
        }
    }

    /// 封帧读回：把离屏原生分辨率渲染目标拷贝至 Staging 纹理并转 RGBA8 交付给等待线程。
    unsafe fn finalize_native_capture(this: *mut c_void, vt: usize) {
        let Ok(mut sess) = capture_session().lock() else {
            return;
        };
        if CAPTURE_STAGE.load(Ordering::Acquire) != CAP_RECORDING {
            if sess.rt_tex != 0 || sess.rtv != 0 || sess.staging_tex != 0 {
                sess.release_gpu_resources();
            }
            return;
        }
        if sess.rec_ctx != this as usize || sess.rt_tex == 0 || sess.staging_tex == 0 {
            return;
        }

        let copy_addr = *((vt as *const usize).add(CTX_COPY_RESOURCE_SLOT));
        let map_addr = *((vt as *const usize).add(CTX_MAP_SLOT));
        let unmap_addr = *((vt as *const usize).add(CTX_UNMAP_SLOT));
        let w = sess.target_w;
        let h = sess.target_h;
        let hdr_mapped = sess.hdr_mapped;

        let result = if copy_addr != 0 && map_addr != 0 && unmap_addr != 0 && w > 0 && h > 0 {
            let fn_copy: FnCopyResource = std::mem::transmute(copy_addr);
            let fn_map: FnMap = std::mem::transmute(map_addr);
            let fn_unmap: FnUnmap = std::mem::transmute(unmap_addr);
            fn_copy(
                this,
                sess.staging_tex as *mut c_void,
                sess.rt_tex as *mut c_void,
            );
            let mut mapped = D3d11MappedSubresource {
                p_data: std::ptr::null_mut(),
                row_pitch: 0,
                depth_pitch: 0,
            };
            let hr = fn_map(
                this,
                sess.staging_tex as *mut c_void,
                0,
                D3D11_MAP_READ,
                0,
                &mut mapped,
            );
            if hr == 0 && !mapped.p_data.is_null() {
                let row_pitch = mapped.row_pitch as usize;
                let row_bytes = (w as usize) * 4;
                let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
                if row_pitch >= row_bytes {
                    for y in 0..h as usize {
                        let src = std::slice::from_raw_parts(
                            (mapped.p_data as *const u8).add(y * row_pitch),
                            row_bytes,
                        );
                        let dst = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
                        for x in 0..w as usize {
                            let o = x * 4;
                            dst[o] = src[o + 2];
                            dst[o + 1] = src[o + 1];
                            dst[o + 2] = src[o];
                            dst[o + 3] = 255;
                        }
                    }
                    fn_unmap(this, sess.staging_tex as *mut c_void, 0);
                    Ok(NativeCapturedFrame {
                        width: w,
                        height: h,
                        rgba,
                        hdr_mapped,
                    })
                } else {
                    fn_unmap(this, sess.staging_tex as *mut c_void, 0);
                    Err("D3D11 Staging 纹理行步幅异常".to_string())
                }
            } else {
                Err(format!("D3D11 Map 读回失败 (0x{hr:08X})"))
            }
        } else {
            Err("D3D11 读回函数不可用".to_string())
        };

        sess.release_gpu_resources();
        CAPTURE_STAGE.store(CAP_IDLE, Ordering::Release);
        if let Some(tx) = sess.tx.take() {
            let _ = tx.send(result);
        }
    }

    /// 热路径：`ID3D11DeviceContext::ClearRenderTargetView` 代理（平时仅 1 次原子读直通）。
    unsafe extern "system" fn hooked_clear_rtv(
        this: *mut c_void,
        p_rtv: *mut c_void,
        color_rgba: *const [f32; 4],
    ) {
        if this.is_null() {
            return;
        }
        let vt = *(this as *const usize);
        let Some(entry) = lookup_ctx_slot(this as usize, vt) else {
            return;
        };
        let orig_addr = entry.orig_clear_rtv.load(Ordering::Acquire);
        if orig_addr == 0 {
            return;
        }
        if CAPTURE_STAGE.load(Ordering::Acquire) == CAP_RECORDING {
            finalize_native_capture(this, vt);
        }
        let orig: FnClearRtv = std::mem::transmute(orig_addr);
        orig(this, p_rtv, color_rgba);
    }

    /// 热路径：`ID3D11DeviceContext::DrawIndexed` 代理（平时仅 1 次原子读 0 开销直通；
    /// 截图瞬间同步把当前主视频与全部 SPU 菜单图层按片源原始分辨率渲染到离屏 RTV）。
    unsafe extern "system" fn hooked_draw_indexed(
        this: *mut c_void,
        index_count: u32,
        start_index_location: u32,
        base_vertex_location: i32,
    ) {
        if this.is_null() {
            return;
        }
        let vt = *(this as *const usize);
        let Some(entry) = lookup_ctx_slot(this as usize, vt) else {
            return;
        };
        let orig_addr = entry.orig_draw_indexed.load(Ordering::Acquire);
        if orig_addr == 0 {
            return;
        }
        let orig_di: FnDrawIndexed = std::mem::transmute(orig_addr);

        let stage = CAPTURE_STAGE.load(Ordering::Acquire);
        if stage == CAP_IDLE || index_count != 6 {
            orig_di(this, index_count, start_index_location, base_vertex_location);
            return;
        }

        // 先无干扰完成正常屏幕绘制
        orig_di(this, index_count, start_index_location, base_vertex_location);

        let tag = entry.last_ps_tag.load(Ordering::Relaxed);

        // 若正处于录制态且迎来下一帧主视频，先封帧读回上一帧完整结果
        if stage == CAP_RECORDING && is_video_ps_tag(tag) {
            finalize_native_capture(this, vt);
            return;
        }

        let orig_rs_addr = entry.orig_rs.load(Ordering::Acquire);
        let orig_cl_addr = entry.orig_clear_rtv.load(Ordering::Acquire);
        let om_get_addr = *((vt as *const usize).add(CTX_OM_GET_RENDER_TARGETS_SLOT));
        let om_set_addr = *((vt as *const usize).add(CTX_OM_SET_RENDER_TARGETS_SLOT));
        let rs_get_addr = *((vt as *const usize).add(CTX_RS_GET_VIEWPORTS_SLOT));
        if orig_rs_addr == 0
            || orig_cl_addr == 0
            || om_get_addr == 0
            || om_set_addr == 0
            || rs_get_addr == 0
        {
            return;
        }
        let orig_rs: FnRsSetViewports = std::mem::transmute(orig_rs_addr);
        let orig_cl: FnClearRtv = std::mem::transmute(orig_cl_addr);
        let fn_om_get: FnOmGetRenderTargets = std::mem::transmute(om_get_addr);
        let fn_om_set: FnOmSetRenderTargets = std::mem::transmute(om_set_addr);
        let fn_rs_get: FnRsGetViewports = std::mem::transmute(rs_get_addr);

        if stage == CAP_ARMED && is_video_ps_tag(tag) {
            let Ok(mut sess) = capture_session().lock() else {
                return;
            };
            if CAPTURE_STAGE.load(Ordering::Acquire) != CAP_ARMED || sess.tx.is_none() {
                return;
            }
            sess.release_gpu_resources();

            let mut pic_vp = entry.load_vp();
            if pic_vp.width < 2.0 || pic_vp.height < 2.0 {
                let mut n = 1u32;
                fn_rs_get(this, &mut n, &mut pic_vp);
            }
            let (tw, th) = resolve_native_capture_size(sess.req_size, pic_vp);

            // 获取关联的 ID3D11Device 并创建本帧专用离屏 RT + Staging 纹理
            let get_dev_addr = *((vt as *const usize).add(CTX_GET_DEVICE_SLOT));
            if get_dev_addr == 0 {
                return;
            }
            let fn_get_dev: FnGetDevice = std::mem::transmute(get_dev_addr);
            let mut dev: *mut c_void = std::ptr::null_mut();
            fn_get_dev(this, &mut dev);
            if dev.is_null() {
                return;
            }
            let dev_vt = *(dev as *const usize);
            let create_tex_addr = *((dev_vt as *const usize).add(DEV_CREATE_TEXTURE2D_SLOT));
            let raw_rtv_addr = *((dev_vt as *const usize).add(DEV_CREATE_RTV_SLOT));
            let hook_rtv_addr = hooked_create_rtv as *const () as usize;
            let create_rtv_addr = if raw_rtv_addr == hook_rtv_addr {
                cold_state()
                    .lock()
                    .ok()
                    .and_then(|g| g.orig_create_rtv.get(&dev_vt).copied())
                    .unwrap_or(0)
            } else {
                raw_rtv_addr
            };
            if create_tex_addr == 0 || create_rtv_addr == 0 {
                com_release(dev);
                return;
            }
            let fn_create_tex: FnCreateTexture2D = std::mem::transmute(create_tex_addr);
            let fn_create_rtv: FnCreateRtv = std::mem::transmute(create_rtv_addr);

            let rt_desc = D3d11Texture2dDesc {
                width: tw,
                height: th,
                mip_levels: 1,
                array_size: 1,
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                sample_desc: DxgiSampleDesc { count: 1, quality: 0 },
                usage: D3D11_USAGE_DEFAULT,
                bind_flags: D3D11_BIND_RENDER_TARGET,
                cpu_access_flags: 0,
                misc_flags: 0,
            };
            let stg_desc = D3d11Texture2dDesc {
                width: tw,
                height: th,
                mip_levels: 1,
                array_size: 1,
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                sample_desc: DxgiSampleDesc { count: 1, quality: 0 },
                usage: D3D11_USAGE_STAGING,
                bind_flags: 0,
                cpu_access_flags: D3D11_CPU_ACCESS_READ,
                misc_flags: 0,
            };

            let mut rt_tex: *mut c_void = std::ptr::null_mut();
            let mut rtv: *mut c_void = std::ptr::null_mut();
            let mut staging_tex: *mut c_void = std::ptr::null_mut();
            let ok = fn_create_tex(dev, &rt_desc, std::ptr::null(), &mut rt_tex) == 0
                && !rt_tex.is_null()
                && fn_create_rtv(dev, rt_tex, std::ptr::null(), &mut rtv) == 0
                && !rtv.is_null()
                && fn_create_tex(dev, &stg_desc, std::ptr::null(), &mut staging_tex) == 0
                && !staging_tex.is_null();
            com_release(dev);
            if !ok {
                com_release(rtv);
                com_release(rt_tex);
                com_release(staging_tex);
                return;
            }

            // 保存当前 OM/RS 状态，切至原分辨率离屏 RTV 绘制主视频后立刻还原
            let mut old_rtv: *mut c_void = std::ptr::null_mut();
            let mut old_dsv: *mut c_void = std::ptr::null_mut();
            fn_om_get(this, 1, &mut old_rtv, &mut old_dsv);
            let mut old_vp_cnt = 1u32;
            let mut old_vp = pic_vp;
            fn_rs_get(this, &mut old_vp_cnt, &mut old_vp);

            let full_vp = D3d11Viewport {
                top_left_x: 0.0,
                top_left_y: 0.0,
                width: tw as f32,
                height: th as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            };
            let black = [0.0f32, 0.0, 0.0, 1.0];
            fn_om_set(this, 1, &rtv, std::ptr::null_mut());
            orig_cl(this, rtv, &black);
            orig_rs(this, 1, &full_vp);
            orig_di(this, index_count, start_index_location, base_vertex_location);

            fn_om_set(this, 1, &old_rtv, old_dsv);
            if old_vp_cnt > 0 {
                orig_rs(this, 1, &old_vp);
            }
            com_release(old_rtv);
            com_release(old_dsv);

            sess.target_w = tw;
            sess.target_h = th;
            sess.hdr_mapped =
                matches!(tag, PS_TAG_HDR_PQ_INJECTED | PS_TAG_HDR_HLG_INJECTED);
            sess.rec_ctx = this as usize;
            sess.rec_pic_vp = pic_vp;
            sess.rt_tex = rt_tex as usize;
            sess.rtv = rtv as usize;
            sess.staging_tex = staging_tex as usize;
            CAPTURE_STAGE.store(CAP_RECORDING, Ordering::Release);
            return;
        }

        if stage == CAP_RECORDING && is_spu_ps_tag(tag) {
            let Ok(sess) = capture_session().lock() else {
                return;
            };
            if CAPTURE_STAGE.load(Ordering::Acquire) != CAP_RECORDING
                || sess.rec_ctx != this as usize
                || sess.rtv == 0
            {
                return;
            }
            let rtv = sess.rtv as *mut c_void;
            let spu_vp = entry.load_vp();
            let mapped_vp = map_spu_viewport_to_native(
                spu_vp,
                sess.rec_pic_vp,
                sess.target_w,
                sess.target_h,
            );

            let mut old_rtv: *mut c_void = std::ptr::null_mut();
            let mut old_dsv: *mut c_void = std::ptr::null_mut();
            fn_om_get(this, 1, &mut old_rtv, &mut old_dsv);
            let mut old_vp_cnt = 1u32;
            let mut old_vp = spu_vp;
            fn_rs_get(this, &mut old_vp_cnt, &mut old_vp);

            fn_om_set(this, 1, &rtv, std::ptr::null_mut());
            orig_rs(this, 1, &mapped_vp);
            orig_di(this, index_count, start_index_location, base_vertex_location);

            fn_om_set(this, 1, &old_rtv, old_dsv);
            if old_vp_cnt > 0 {
                orig_rs(this, 1, &old_vp);
            }
            com_release(old_rtv);
            com_release(old_dsv);
        }
    }

    pub fn capture_d3d11_native_rgba_x64(
        video_size: (u32, u32),
        timeout: std::time::Duration,
    ) -> Result<NativeCapturedFrame, String> {
        let _guard = capture_call_lock()
            .lock()
            .map_err(|_| "D3D11 截图锁异常".to_string())?;
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut sess = capture_session()
                .lock()
                .map_err(|_| "D3D11 捕获状态锁异常".to_string())?;
            unsafe {
                sess.release_gpu_resources();
            }
            sess.req_size = video_size;
            sess.tx = Some(tx);
            CAPTURE_STAGE.store(CAP_ARMED, Ordering::Release);
        }

        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                CAPTURE_STAGE.store(CAP_IDLE, Ordering::Release);
                if let Ok(mut sess) = capture_session().lock() {
                    sess.tx = None;
                    unsafe {
                        sess.release_gpu_resources();
                    }
                }
                Err("等待 D3D11 原生分辨率渲染帧超时".to_string())
            }
        }
    }

    #[inline]
    unsafe fn sync_and_bind_hdr_cb(this: *mut c_void, vt: usize, entry: &CtxEntry) {
        let cb_ptr = entry.hdr_cb.load(Ordering::Acquire) as *mut c_void;
        if cb_ptr.is_null() {
            return;
        }
        let cur_ver = HDR_PARAMS_VERSION.load(Ordering::Acquire);
        if entry.cb_ver.load(Ordering::Relaxed) != cur_ver {
            let map_addr = *((vt as *const usize).add(CTX_MAP_SLOT));
            let unmap_addr = *((vt as *const usize).add(CTX_UNMAP_SLOT));
            if map_addr != 0 && unmap_addr != 0 {
                let fn_map: FnMap = std::mem::transmute(map_addr);
                let fn_unmap: FnUnmap = std::mem::transmute(unmap_addr);
                let mut mapped = D3d11MappedSubresource {
                    p_data: std::ptr::null_mut(),
                    row_pitch: 0,
                    depth_pitch: 0,
                };
                if fn_map(this, cb_ptr, 0, D3D11_MAP_WRITE_DISCARD, 0, &mut mapped) == 0
                    && !mapped.p_data.is_null()
                {
                    let data = pack_hdr_cb_data();
                    std::ptr::copy_nonoverlapping(data.as_ptr(), mapped.p_data as *mut f32, 4);
                    fn_unmap(this, cb_ptr, 0);
                    entry.cb_ver.store(cur_ver, Ordering::Release);
                }
            }
        }
        let set_cb_addr = *((vt as *const usize).add(CTX_PS_SET_CONSTANT_BUFFERS_SLOT));
        if set_cb_addr != 0 {
            let fn_set_cb: FnPsSetConstantBuffers = std::mem::transmute(set_cb_addr);
            let arr = [cb_ptr];
            fn_set_cb(this, 2, 1, arr.as_ptr());
        }
    }

    /// 热路径：`ID3D11DeviceContext::PSSetShader` 代理（100% 无锁）。
    /// 命中注入的 HDR 主视频或 SPU 菜单 Shader 时自动同步 `register(b2)` 常量缓冲，并更新实时 HDR 流探测状态。
    unsafe extern "system" fn hooked_ps_set_shader(
        this: *mut c_void,
        p_pixel_shader: *mut c_void,
        pp_class_instances: *const *mut c_void,
        num_class_instances: u32,
    ) {
        if this.is_null() {
            return;
        }
        let vt = *(this as *const usize);
        let Some(entry) = lookup_ctx_slot(this as usize, vt) else {
            return;
        };
        let orig_addr = entry.orig_ps_set.load(Ordering::Acquire);
        if orig_addr == 0 {
            return;
        }
        let orig: FnPsSetShader = std::mem::transmute(orig_addr);
        orig(this, p_pixel_shader, pp_class_instances, num_class_instances);

        let tag = lookup_ps_tag(p_pixel_shader as usize);
        entry.last_ps_tag.store(tag, Ordering::Relaxed);
        match tag {
            PS_TAG_SDR_VIDEO => {
                ACTIVE_HDR_KIND.store(0, Ordering::Relaxed);
                if ACTIVE_HDR_TONEMAPPING_PQ.swap(false, Ordering::Relaxed) {
                    HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
                }
            }
            PS_TAG_HDR_PQ_PASSTHRU => {
                ACTIVE_HDR_KIND.store(1, Ordering::Relaxed);
                if ACTIVE_HDR_TONEMAPPING_PQ.swap(false, Ordering::Relaxed) {
                    HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
                }
            }
            PS_TAG_HDR_HLG_PASSTHRU => {
                ACTIVE_HDR_KIND.store(2, Ordering::Relaxed);
                if ACTIVE_HDR_TONEMAPPING_PQ.swap(false, Ordering::Relaxed) {
                    HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
                }
            }
            PS_TAG_HDR_PQ_INJECTED | PS_TAG_HDR_HLG_INJECTED => {
                let is_pq = tag == PS_TAG_HDR_PQ_INJECTED;
                ACTIVE_HDR_KIND.store(if is_pq { 1 } else { 2 }, Ordering::Relaxed);
                if ACTIVE_HDR_TONEMAPPING_PQ.swap(is_pq, Ordering::Relaxed) != is_pq {
                    HDR_PARAMS_VERSION.fetch_add(1, Ordering::Release);
                }
                sync_and_bind_hdr_cb(this, vt, entry);
            }
            PS_TAG_SPU_INJECTED => {
                sync_and_bind_hdr_cb(this, vt, entry);
            }
            _ => {}
        }
    }

    /// 冷路径：`D3DCompile` 代理，按需将 VLC HDR → SDR Shader 热替换为电影级多算法 HLSL。
    unsafe extern "system" fn hooked_d3d_compile(
        p_src_data: *const c_void,
        src_data_size: usize,
        p_source_name: *const c_char,
        p_defines: *const c_void,
        p_include: *const c_void,
        p_entrypoint: *const c_char,
        p_target: *const c_char,
        flags1: u32,
        flags2: u32,
        pp_code: *mut *mut c_void,
        pp_error_msgs: *mut *mut c_void,
    ) -> i32 {
        let orig_addr = ORIG_D3D_COMPILE.load(Ordering::Acquire);
        if orig_addr == 0 {
            return -2147467259; // E_FAIL
        }
        let orig: FnD3dCompile = std::mem::transmute(orig_addr);

        let mut detected_tag: u8 = 0;
        let mut hr: i32 = -1;
        let mut used_patched = false;

        if !p_src_data.is_null() && src_data_size > 32 && !p_target.is_null() {
            if let Ok(tgt) = CStr::from_ptr(p_target).to_str() {
                if tgt.starts_with("ps_") {
                    let bytes = std::slice::from_raw_parts(p_src_data as *const u8, src_data_size);
                    if let Ok(src_str) = std::str::from_utf8(bytes) {
                        let is_pq = src_str.contains("ST2084_m1");
                        let is_hlg = src_str.contains("inverse_HLG(rgb.");
                        let is_hdr_to_sdr = src_str.contains("HABLE_DIV") && (is_pq || is_hlg);
                        let is_video_plane = src_str.contains("shaderTexture[1]")
                            || src_str.contains("sample.a  = 1")
                            || src_str.contains("sample.a = 1");

                        if is_hdr_to_sdr {
                            if let Some(patched) = rewrite_vlc_hdr_hlsl(src_str) {
                                let pb = patched.as_bytes();
                                hr = orig(
                                    pb.as_ptr() as *const c_void,
                                    pb.len(),
                                    p_source_name,
                                    p_defines,
                                    p_include,
                                    p_entrypoint,
                                    p_target,
                                    flags1,
                                    flags2,
                                    pp_code,
                                    pp_error_msgs,
                                );
                                if hr == 0 {
                                    used_patched = true;
                                    detected_tag = if is_pq {
                                        PS_TAG_HDR_PQ_INJECTED
                                    } else {
                                        PS_TAG_HDR_HLG_INJECTED
                                    };
                                }
                            }
                        } else if is_pq {
                            detected_tag = PS_TAG_HDR_PQ_PASSTHRU;
                        } else if is_hlg {
                            detected_tag = PS_TAG_HDR_HLG_PASSTHRU;
                        } else if is_video_plane {
                            detected_tag = PS_TAG_SDR_VIDEO;
                        } else if let Some(patched) = rewrite_vlc_spu_hlsl(src_str) {
                            let pb = patched.as_bytes();
                            hr = orig(
                                pb.as_ptr() as *const c_void,
                                pb.len(),
                                p_source_name,
                                p_defines,
                                p_include,
                                p_entrypoint,
                                p_target,
                                flags1,
                                flags2,
                                pp_code,
                                pp_error_msgs,
                            );
                            if hr == 0 {
                                used_patched = true;
                                detected_tag = PS_TAG_SPU_INJECTED;
                            }
                        } else if src_str.contains("shaderTexture[0].Sample") {
                            detected_tag = PS_TAG_SPU_GENERIC;
                        }
                    }
                }
            }
        }

        if !used_patched {
            hr = orig(
                p_src_data,
                src_data_size,
                p_source_name,
                p_defines,
                p_include,
                p_entrypoint,
                p_target,
                flags1,
                flags2,
                pp_code,
                pp_error_msgs,
            );
        }

        if hr == 0 && detected_tag != 0 && !pp_code.is_null() {
            let blob = *pp_code;
            if !blob.is_null() {
                let bvt = *(blob as *const usize);
                if bvt != 0 {
                    let fn_ptr: FnBlobGetPtr =
                        std::mem::transmute(*((bvt as *const usize).add(BLOB_GET_PTR_SLOT)));
                    let fn_sz: FnBlobGetSize =
                        std::mem::transmute(*((bvt as *const usize).add(BLOB_GET_SIZE_SLOT)));
                    let ptr = fn_ptr(blob) as usize;
                    let sz = fn_sz(blob);
                    if ptr != 0 && sz > 0 {
                        if let Ok(mut st) = cold_state().lock() {
                            if st.recent_blobs.len() >= 32 {
                                st.recent_blobs.remove(0);
                            }
                            st.recent_blobs.push((ptr, sz, detected_tag));
                        }
                    }
                }
            }
        }

        hr
    }

    /// 冷路径：`ID3D11Device::CreatePixelShader` 代理，将已标记字节码映射至 `ID3D11PixelShader*`。
    unsafe extern "system" fn hooked_create_pixel_shader(
        this: *mut c_void,
        p_bytecode: *const c_void,
        bytecode_len: usize,
        p_class_linkage: *mut c_void,
        pp_pixel_shader: *mut *mut c_void,
    ) -> i32 {
        let orig_addr = {
            let vt = *(this as *const usize);
            cold_state()
                .lock()
                .ok()
                .and_then(|g| g.orig_create_ps.get(&vt).copied())
        };
        let Some(addr) = orig_addr else {
            return -2147467259; // E_FAIL
        };
        let orig: FnCreatePixelShader = std::mem::transmute(addr);
        let hr = orig(
            this,
            p_bytecode,
            bytecode_len,
            p_class_linkage,
            pp_pixel_shader,
        );
        if hr == 0 && !pp_pixel_shader.is_null() {
            let ps_ptr = *pp_pixel_shader as usize;
            if ps_ptr != 0 {
                if let Ok(mut st) = cold_state().lock() {
                    let tag = st
                        .recent_blobs
                        .iter()
                        .rev()
                        .find(|&&(p, s, _)| p == (p_bytecode as usize) && s == bytecode_len)
                        .map(|&(_, _, t)| t);
                    if let Some(t) = tag {
                        register_ps_tag(ps_ptr, t);
                    }
                    let ctx_opt = st.dev_to_ctx.get(&(this as usize)).copied();
                    rearm_dev_and_ctx(Some(this as usize), ctx_opt, &mut st);
                }
            }
        }
        hr
    }

    /// 冷路径：`ID3D11Device::CreateRenderTargetView` 代理。
    /// VLC 在 `CreateSwapChain` 后必定紧接调用此方法绑定 BackBuffer RTV，
    /// 此处立即重挂可捕获 Windows 11 `CreateSwapChain` 延迟覆写的多线程 Context vtable。
    unsafe extern "system" fn hooked_create_rtv(
        this: *mut c_void,
        p_resource: *mut c_void,
        p_desc: *const c_void,
        pp_rt_view: *mut *mut c_void,
    ) -> i32 {
        let orig_addr = {
            let vt = *(this as *const usize);
            cold_state()
                .lock()
                .ok()
                .and_then(|g| g.orig_create_rtv.get(&vt).copied())
        };
        let Some(addr) = orig_addr else {
            return -2147467259; // E_FAIL
        };
        let orig: FnCreateRtv = std::mem::transmute(addr);
        let hr = orig(this, p_resource, p_desc, pp_rt_view);
        if hr == 0 {
            if let Ok(mut st) = cold_state().lock() {
                let ctx_opt = st.dev_to_ctx.get(&(this as usize)).copied();
                rearm_dev_and_ctx(Some(this as usize), ctx_opt, &mut st);
            }
        }
        hr
    }

    /// 通过 COM QueryInterface 从 `ID3D10Multithread` 反查其所属 `ID3D11Device` / `ID3D11DeviceContext`。
    unsafe fn query_com_iface(obj: *mut c_void, iid: &[u8; 16]) -> Option<usize> {
        if obj.is_null() {
            return None;
        }
        let vt = *(obj as *const usize);
        if vt == 0 {
            return None;
        }
        let qi_addr = *((vt as *const usize).add(QUERY_INTERFACE_SLOT));
        if qi_addr == 0 {
            return None;
        }
        let fn_qi: FnQueryInterface = std::mem::transmute(qi_addr);
        let mut out: *mut c_void = std::ptr::null_mut();
        if fn_qi(obj, iid.as_ptr(), &mut out) == 0 && !out.is_null() {
            let p = out as usize;
            com_release(out);
            return Some(p);
        }
        None
    }

    /// 冷路径：`ID3D10Multithread::SetMultithreadProtected` 代理。
    /// 启用多线程保护后 `d3d11.dll` 会同时覆写 `ID3D11DeviceContext` 与 `ID3D11Device` 内联 vtable，此处立即重挂。
    unsafe extern "system" fn hooked_set_multithread_protected(
        mt_this: *mut c_void,
        b_enable: c_int,
    ) -> c_int {
        let (orig_addr, mut ctx_ptr, mut dev_ptr) = {
            let vt = *(mt_this as *const usize);
            let st = cold_state().lock().ok();
            let orig = st.as_ref().and_then(|g| g.orig_set_mt.get(&vt).copied());
            let ctx = st
                .as_ref()
                .and_then(|g| g.mt_to_ctx.get(&(mt_this as usize)).copied());
            let dev = st
                .as_ref()
                .and_then(|g| g.mt_to_dev.get(&(mt_this as usize)).copied());
            (orig, ctx, dev)
        };
        let Some(addr) = orig_addr else {
            return 0;
        };
        let orig: FnSetMultithreadProtected = std::mem::transmute(addr);
        let ret = orig(mt_this, b_enable);

        // 若 mt_this 未经挂钩的 QI 路径获取（如子接口查询），直接通过 COM 聚合反查所属 Device / Context
        if ctx_ptr.is_none() {
            ctx_ptr = query_com_iface(mt_this, &IID_ID3D11_DEVICE_CONTEXT);
        }
        if dev_ptr.is_none() {
            dev_ptr = query_com_iface(mt_this, &IID_ID3D11_DEVICE);
        }
        if let Ok(mut st) = cold_state().lock() {
            if ctx_ptr.is_none() {
                if let Some(d) = dev_ptr {
                    ctx_ptr = st.dev_to_ctx.get(&d).copied();
                }
            }
            if dev_ptr.is_none() {
                if let Some(c) = ctx_ptr {
                    dev_ptr = st.ctx_to_dev.get(&c).copied();
                }
            }
            rearm_dev_and_ctx(dev_ptr, ctx_ptr, &mut st);
        }
        ret
    }

    /// 冷路径：监听 `ID3D11Device` / `ID3D11DeviceContext` 的 `QueryInterface`。
    /// 除捕获 `IID_ID3D10Multithread` 外，任意 QI（如 `IID_ID3D11VideoContext` / `IID_ID3D11VideoDevice`）
    /// 返回后均即时核查并重挂内联 vtable，彻底消除 Windows 11 硬解线程与渲染线程的 vtable 覆写竞态。
    unsafe extern "system" fn hooked_query_interface(
        this: *mut c_void,
        riid: *const u8,
        ppv: *mut *mut c_void,
    ) -> i32 {
        let orig_addr = {
            let vt = *(this as *const usize);
            cold_state()
                .lock()
                .ok()
                .and_then(|g| g.orig_qi.get(&vt).copied())
        };
        let Some(addr) = orig_addr else {
            return -2147467259; // E_FAIL
        };
        let orig: FnQueryInterface = std::mem::transmute(addr);
        let hr = orig(this, riid, ppv);
        if hr == 0 && !riid.is_null() && !ppv.is_null() {
            let out_ptr = *ppv;
            let guid = std::slice::from_raw_parts(riid, 16);
            if let Ok(mut st) = cold_state().lock() {
                let ctx = st
                    .dev_to_ctx
                    .get(&(this as usize))
                    .copied()
                    .unwrap_or(this as usize);
                let dev = st
                    .ctx_to_dev
                    .get(&(this as usize))
                    .copied()
                    .unwrap_or(this as usize);

                if !out_ptr.is_null() && guid == IID_ID3D10_MULTITHREAD {
                    if st.mt_to_ctx.len() > 256 {
                        st.mt_to_ctx.clear();
                        st.mt_to_dev.clear();
                    }
                    st.mt_to_ctx.insert(out_ptr as usize, ctx);
                    st.mt_to_dev.insert(out_ptr as usize, dev);

                    let mt_vt = *(out_ptr as *const usize);
                    if mt_vt != 0 {
                        let slot_ptr = (mt_vt as *mut usize).add(MT_SET_PROTECTED_SLOT);
                        let cur = std::ptr::read_volatile(slot_ptr);
                        let hook_addr = hooked_set_multithread_protected as *const () as usize;
                        if cur != 0 && cur != hook_addr {
                            st.orig_set_mt.insert(mt_vt, cur);
                            let _ = patch_ptr_slot(slot_ptr, hook_addr);
                        }
                    }
                }

                // 任意 QI（尤其是 d3d11va 请求 ID3D11VideoContext/Device）后立即核查重挂内联 vtable
                let ctx_opt = if st.ctx_to_dev.contains_key(&ctx) || st.ctx_to_hdr_cb.contains_key(&ctx) {
                    Some(ctx)
                } else {
                    None
                };
                let dev_opt = if st.dev_to_ctx.contains_key(&dev) {
                    Some(dev)
                } else {
                    None
                };
                rearm_dev_and_ctx(dev_opt, ctx_opt, &mut st);
            }
        }
        hr
    }

    /// 冷路径：`D3D11CreateDevice` 包装器（仅由 `libdirect3d11_plugin.dll` 触发）。
    unsafe extern "system" fn wrapped_d3d11_create_device(
        adapter: *mut c_void,
        driver_type: u32,
        software: *mut c_void,
        flags: u32,
        p_feature_levels: *const u32,
        feature_levels: u32,
        sdk_version: u32,
        pp_device: *mut *mut c_void,
        p_feature_level: *mut u32,
        pp_immediate_context: *mut *mut c_void,
    ) -> i32 {
        let orig_addr = ORIG_CREATE_DEVICE.load(Ordering::Acquire);
        if orig_addr == 0 {
            return -2147467259; // E_FAIL
        }
        let orig: FnD3d11CreateDevice = std::mem::transmute(orig_addr);
        let hr = orig(
            adapter,
            driver_type,
            software,
            flags,
            p_feature_levels,
            feature_levels,
            sdk_version,
            pp_device,
            p_feature_level,
            pp_immediate_context,
        );
        if hr == 0 && !pp_immediate_context.is_null() {
            let ctx = *pp_immediate_context;
            let dev = if !pp_device.is_null() {
                *pp_device
            } else {
                std::ptr::null_mut()
            };
            if !ctx.is_null() {
                // 为该 D3D11 设备创建一个 16 字节动态 ConstantBuffer 供 HDR b2 槽位实时刷新
                let mut hdr_cb: *mut c_void = std::ptr::null_mut();
                if !dev.is_null() {
                    let dev_vt = *(dev as *const usize);
                    if dev_vt != 0 {
                        let cb_fn_addr = *((dev_vt as *const usize).add(DEV_CREATE_BUFFER_SLOT));
                        if cb_fn_addr != 0 {
                            let fn_cb: FnCreateBuffer = std::mem::transmute(cb_fn_addr);
                            let desc = D3d11BufferDesc {
                                byte_width: 16,
                                usage: D3D11_USAGE_DYNAMIC,
                                bind_flags: D3D11_BIND_CONSTANT_BUFFER,
                                cpu_access_flags: D3D11_CPU_ACCESS_WRITE,
                                misc_flags: 0,
                                structure_byte_stride: 0,
                            };
                            let init_vals = pack_hdr_cb_data();
                            let init_data = D3d11SubresourceData {
                                p_sys_mem: init_vals.as_ptr() as *const c_void,
                                sys_mem_pitch: 0,
                                sys_mem_slice_pitch: 0,
                            };
                            let _ = fn_cb(dev, &desc, &init_data, &mut hdr_cb);
                        }
                    }
                }

                if let Ok(mut st) = cold_state().lock() {
                    if !hdr_cb.is_null() {
                        if st.ctx_to_hdr_cb.len() > 256 {
                            st.ctx_to_hdr_cb.clear();
                        }
                        st.ctx_to_hdr_cb.insert(ctx as usize, hdr_cb as usize);
                    }
                    patch_ctx_slots(ctx, Some(hdr_cb));

                    if !dev.is_null() {
                        if st.dev_to_ctx.len() > 256 {
                            st.dev_to_ctx.clear();
                            st.ctx_to_dev.clear();
                        }
                        st.dev_to_ctx.insert(dev as usize, ctx as usize);
                        st.ctx_to_dev.insert(ctx as usize, dev as usize);
                        patch_device_create_ps(dev, &mut st);
                    }

                    patch_obj_qi(ctx, &mut st);
                    patch_obj_qi(dev, &mut st);

                    // 预先通过 ctx/dev 探测 ID3D10Multithread vtable 并挂钩 SetMultithreadProtected，
                    // 防止后续 VLC 经由子接口（如 ID3D11Device1/Context1）启用多线程保护时绕过 QI。
                    for probe_obj in [ctx, dev] {
                        if probe_obj.is_null() {
                            continue;
                        }
                        let pvt = *(probe_obj as *const usize);
                        let orig_qi_addr = st.orig_qi.get(&pvt).copied().unwrap_or(0);
                        if orig_qi_addr != 0 {
                            let fn_qi: FnQueryInterface = std::mem::transmute(orig_qi_addr);
                            let mut mt_out: *mut c_void = std::ptr::null_mut();
                            if fn_qi(probe_obj, IID_ID3D10_MULTITHREAD.as_ptr(), &mut mt_out) == 0
                                && !mt_out.is_null()
                            {
                                st.mt_to_ctx.insert(mt_out as usize, ctx as usize);
                                if !dev.is_null() {
                                    st.mt_to_dev.insert(mt_out as usize, dev as usize);
                                }
                                let mt_vt = *(mt_out as *const usize);
                                if mt_vt != 0 {
                                    let slot_ptr = (mt_vt as *mut usize).add(MT_SET_PROTECTED_SLOT);
                                    let cur = std::ptr::read_volatile(slot_ptr);
                                    let hook_addr =
                                        hooked_set_multithread_protected as *const () as usize;
                                    if cur != 0 && cur != hook_addr {
                                        st.orig_set_mt.insert(mt_vt, cur);
                                        let _ = patch_ptr_slot(slot_ptr, hook_addr);
                                    }
                                }
                                com_release(mt_out);
                            }
                        }
                    }
                }
            }
        }
        hr
    }

    /// 冷路径：仅替换 `libdirect3d11_plugin.dll` 的 `GetProcAddress`，捕获 `D3D11CreateDevice` 与 `D3DCompile`。
    unsafe extern "system" fn hooked_get_proc_address(
        hmodule: *mut c_void,
        proc_name: *const c_char,
    ) -> *mut c_void {
        let orig_addr = ORIG_GET_PROC.load(Ordering::Acquire);
        if orig_addr == 0 {
            return std::ptr::null_mut();
        }
        let orig: FnGetProcAddress = std::mem::transmute(orig_addr);
        let res = orig(hmodule, proc_name);
        if !res.is_null() && (proc_name as usize) > 0xFFFF {
            if let Ok(name) = CStr::from_ptr(proc_name).to_str() {
                if name == "D3D11CreateDevice" {
                    ORIG_CREATE_DEVICE.store(res as usize, Ordering::Release);
                    return wrapped_d3d11_create_device as *const () as *mut c_void;
                }
                if name == "D3DCompile" {
                    ORIG_D3D_COMPILE.store(res as usize, Ordering::Release);
                    return hooked_d3d_compile as *const () as *mut c_void;
                }
            }
        }
        res
    }

    /// 解析 64 位 PE 模块 IAT，替换 `GetProcAddress` 导入槽位。
    unsafe fn patch_module_iat_get_proc_address(base: usize, new_fn: usize) -> bool {
        if base == 0 {
            return false;
        }
        let dos_magic = *(base as *const u16);
        if dos_magic != 0x5A4D {
            return false;
        }
        let e_lfanew = *((base + 0x3C) as *const u32) as usize;
        if !(0x40..0x4000).contains(&e_lfanew) {
            return false;
        }
        let nt = base + e_lfanew;
        if *(nt as *const u32) != 0x0000_4550 {
            return false;
        }
        let opt = nt + 24;
        if *(opt as *const u16) != 0x020B {
            return false;
        }
        let num_rva = *((opt + 108) as *const u32);
        if num_rva <= 1 {
            return false;
        }
        let imp_rva = *((opt + 120) as *const u32) as usize;
        if imp_rva == 0 {
            return false;
        }

        let mut desc = base + imp_rva;
        let mut patched_any = false;
        loop {
            let orig_first = *(desc as *const u32) as usize;
            let name_rva = *((desc + 12) as *const u32) as usize;
            let first_thunk = *((desc + 16) as *const u32) as usize;
            if name_rva == 0 {
                break;
            }
            if let Ok(dll_name) = CStr::from_ptr((base + name_rva) as *const c_char).to_str() {
                let low = dll_name.to_ascii_lowercase();
                if low == "kernel32.dll" || low.starts_with("api-ms-win-core-libraryloader-") {
                    let mut oft = base + if orig_first != 0 { orig_first } else { first_thunk };
                    let mut ft = base + first_thunk;
                    loop {
                        let val = std::ptr::read_unaligned(oft as *const u64);
                        if val == 0 {
                            break;
                        }
                        if (val & (1u64 << 63)) == 0 {
                            let name_ptr = (base + (val as usize) + 2) as *const c_char;
                            if let Ok(fn_name) = CStr::from_ptr(name_ptr).to_str() {
                                if fn_name == "GetProcAddress" {
                                    let slot_ptr = ft as *mut usize;
                                    if std::ptr::read_unaligned(slot_ptr) != new_fn
                                        && patch_ptr_slot(slot_ptr, new_fn)
                                    {
                                        patched_any = true;
                                    }
                                }
                            }
                        }
                        oft += 8;
                        ft += 8;
                    }
                }
            }
            desc += 20;
        }
        patched_any
    }

    pub fn install_for_vlc_dir_x64(vlc_dir: &Path) {
        unsafe {
            install_spu_render_fix_x64(vlc_dir);
        }

        let plugin_path = vlc_dir
            .join("plugins")
            .join("video_output")
            .join("libdirect3d11_plugin.dll");
        if !plugin_path.is_file() {
            return;
        }

        unsafe {
            if ORIG_GET_PROC.load(Ordering::Acquire) == 0 {
                let k32_name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
                let hk32 = GetModuleHandleW(k32_name.as_ptr());
                if hk32.is_null() {
                    return;
                }
                let Some(gpa) = GetProcAddress(hk32, b"GetProcAddress\0".as_ptr()) else {
                    return;
                };
                ORIG_GET_PROC.store(gpa as usize, Ordering::Release);
            }

            let mut wide: Vec<u16> = plugin_path.to_string_lossy().encode_utf16().collect();
            wide.push(0);
            let hmod = LoadLibraryW(wide.as_ptr());
            if hmod.is_null() {
                return;
            }
            let base = hmod as usize;

            let Ok(mut st) = cold_state().lock() else {
                return;
            };
            if st.patched_modules.contains(&base) {
                return;
            }
            let hook_addr = hooked_get_proc_address as *const () as usize;
            if patch_module_iat_get_proc_address(base, hook_addr) {
                st.patched_modules.insert(base);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_viewport_keeps_exact_integers() {
        let vp = D3d11Viewport {
            top_left_x: 50.0,
            top_left_y: 0.0,
            width: 1820.0,
            height: 1024.0,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        assert_eq!(snap_viewport(&vp), None);
    }

    #[test]
    fn snap_viewport_seals_all_shokugeki_bog_seams() {
        let bogs: &[(u32, u32, u32, u32)] = &[
            (0, 912, 211, 168),
            (211, 912, 1576, 20),
            (211, 1001, 1576, 79),
            (1787, 912, 133, 168),
            (211, 932, 149, 69),
            (360, 932, 200, 69),
            (560, 932, 91, 69),
            (651, 932, 154, 69),
            (805, 932, 240, 69),
            (1045, 932, 45, 69),
            (1090, 932, 697, 14),
            (1090, 946, 341, 19),
            (1090, 965, 341, 36),
            (1431, 946, 57, 55),
            (1488, 946, 172, 36),
            (1660, 946, 94, 36),
            (1754, 946, 33, 36),
            (1488, 982, 299, 19),
        ];

        let cases: &[(f32, f32, u32, u32)] = &[
            (0.0, 0.0, 1024, 576),
            (0.0, 0.0, 1280, 720),
            (0.0, 0.0, 1366, 768),
            (0.0, 0.0, 1440, 810),
            (0.0, 0.0, 1600, 900),
            (50.0, 0.0, 1820, 1024),
            (137.0, 0.0, 1111, 625),
            (0.0, 0.0, 1920, 1080),
            (0.0, 0.0, 2560, 1440),
        ];

        for &(px, py, pw, ph) in cases {
            let sx = pw as f32 / 1920.0;
            let sy = ph as f32 / 1080.0;
            let gx0 = (px + 0.5).floor() as i32;
            let gx1 = (px + pw as f32 + 0.5).floor() as i32;
            let gy0 = (py + 912.0 * sy + 0.5).floor() as i32;
            let gy1 = (py + 1080.0 * sy + 0.5).floor() as i32;
            let gw = (gx1 - gx0) as usize;
            let gh = (gy1 - gy0) as usize;
            let mut cover = vec![0u8; gw * gh];

            for &(bx, by, bw, bh) in bogs {
                let raw = D3d11Viewport {
                    top_left_x: px + bx as f32 * sx,
                    top_left_y: py + by as f32 * sy,
                    width: bw as f32 * sx,
                    height: bh as f32 * sy,
                    min_depth: 0.0,
                    max_depth: 1.0,
                };
                let eff = snap_viewport(&raw).unwrap_or(raw);
                let x0 = eff.top_left_x as i32;
                let y0 = eff.top_left_y as i32;
                let x1 = x0 + eff.width as i32;
                let y1 = y0 + eff.height as i32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let ix = (x - gx0) as usize;
                        let iy = (y - gy0) as usize;
                        cover[iy * gw + ix] += 1;
                    }
                }
            }

            assert!(
                cover.iter().all(|&c| c == 1),
                "case ({px},{py},{pw}x{ph}) 出现缝隙或重叠"
            );
        }
    }

    #[test]
    fn snap_viewport_handles_negative_and_tiny() {
        let vp = D3d11Viewport {
            top_left_x: -0.6,
            top_left_y: 10.7,
            width: 0.2,
            height: 0.3,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let s = snap_viewport(&vp).expect("fractional viewport should snap");
        assert_eq!(s.top_left_x, -1.0);
        assert_eq!(s.top_left_y, 11.0);
        assert_eq!(s.width, 1.0);
        assert_eq!(s.height, 1.0);
    }

    #[test]
    fn rewrite_vlc_hdr_hlsl_patches_st2084_and_ignores_sdr() {
        let sample_hdr = r#"
  inline float4 sourceToLinear(float4 rgb) {
      const float ST2084_m1 = 2610.0 / (4096.0 * 4);
      return rgb * 10000;
  }
  inline float4 toneMapping(float4 rgb) {
      static const float4 HABLE_DIV = hable(11.2);
      return rgb;
  }
  float4 main( PS_INPUT In ) : SV_TARGET
  {
    rgb = sourceToLinear(rgb);
    rgb = transformPrimaries(rgb);
    rgb = toneMapping(rgb);
    rgb = linearToDisplay(rgb);
    return rgb;
  }"#;
        let out = rewrite_vlc_hdr_hlsl(sample_hdr).expect("HDR shader should be rewritten");
        assert!(out.contains("BDMS_HDR_PARAMS : register(b2)"));
        assert!(out.contains("bdms_hdr_pipeline(rgb)"));
        assert!(!out.contains("rgb = toneMapping(rgb);"));
        assert!(rewrite_vlc_hdr_hlsl("float4 main() { return float4(1,1,1,1); }").is_none());
    }

    #[test]
    fn rewrite_vlc_spu_hlsl_patches_rgba_and_skips_yuv() {
        let sample_spu = r#"
  inline float4 sampleTexture(SamplerState samplerState, float3 coords) {
      float4 sample;
      sample = shaderTexture[0].Sample(samplerState, coords);
      return sample;
  }
  float4 main( PS_INPUT In ) : SV_TARGET
  {
    rgb = sourceToLinear(rgb);
    rgb = transformPrimaries(rgb);
    rgb = toneMapping(rgb);
    rgb = linearToDisplay(rgb);
    return float4(rgb.rgb, saturate(opacity));
  }"#;
        let out = rewrite_vlc_spu_hlsl(sample_spu).expect("SPU RGBA shader should be rewritten");
        assert!(out.contains("BDMS_HDR_PARAMS : register(b2)"));
        assert!(out.contains("bdms_spu_hdr_pipeline(rgb)"));
        assert!(out.contains("BdmsParams.w < 0.5"));
        assert!(out.contains("1.6604910"));

        // 多平面 YUV 主视频与无 Alpha 的 AYUV 绝不被误改写
        let yuv = sample_spu.replace(
            "sample = shaderTexture[0].Sample(samplerState, coords);",
            "sample.x = shaderTexture[0].Sample(samplerState, coords).x;\nsample.yz = shaderTexture[1].Sample(samplerState, coords).xy;",
        );
        assert!(rewrite_vlc_spu_hlsl(&yuv).is_none());

        let ayuv = sample_spu.replace(
            "sample = shaderTexture[0].Sample(samplerState, coords);",
            "sample.x = shaderTexture[0].Sample(samplerState, coords).x;\nsample.a = 1;",
        );
        assert!(rewrite_vlc_spu_hlsl(&ayuv).is_none());
    }

    #[test]
    fn resolve_native_capture_size_preserves_bd_and_corrects_dvd_sar() {
        let vp_small_16_9 = D3d11Viewport {
            top_left_x: 120.0,
            top_left_y: 0.0,
            width: 800.0,
            height: 450.0,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        // 小窗口 800x450 下，4K UHD 与 1080p 蓝光严格还原为片源原始分辨率
        assert_eq!(
            resolve_native_capture_size((3840, 2160), vp_small_16_9),
            (3840, 2160)
        );
        assert_eq!(
            resolve_native_capture_size((1920, 1080), vp_small_16_9),
            (1920, 1080)
        );
        // DVD 720x480 16:9 变形宽银幕矫正为 854x480（不压扁、不降采样）
        assert_eq!(
            resolve_native_capture_size((720, 480), vp_small_16_9),
            (854, 480)
        );
    }

    #[test]
    fn map_spu_viewport_to_native_restores_exact_full_hd_coords() {
        let pic_vp = D3d11Viewport {
            top_left_x: 50.0,
            top_left_y: 20.0,
            width: 960.0,
            height: 540.0,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let spu_vp = D3d11Viewport {
            top_left_x: 50.0 + 211.0 * 0.5,
            top_left_y: 20.0 + 912.0 * 0.5,
            width: 1576.0 * 0.5,
            height: 168.0 * 0.5,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let mapped = map_spu_viewport_to_native(spu_vp, pic_vp, 1920, 1080);
        assert_eq!(mapped.top_left_x, 211.0);
        assert_eq!(mapped.top_left_y, 912.0);
        assert_eq!(mapped.width, 1576.0);
        assert_eq!(mapped.height, 168.0);
    }
}
