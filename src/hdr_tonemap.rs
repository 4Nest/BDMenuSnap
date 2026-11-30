//! HDR → SDR 电影级亮度与色调映射核心（纯 Rust 实现，与 D3D11 GPU HLSL 着色器严格同构）。
//!
//! 职责：
//! 1. 为原生 4K UHD 截图（`libvlc_video_take_snapshot` 产出的未映射 Raw PQ / HLG BT.2020 PNG）
//!    提供零外部依赖的精准色调映射与柔和色域压缩，输出与实时预览一致的 SDR PNG；
//! 2. 附带轻量确定性三角分布抖动（TPDF dithering），彻底抑制 8-bit 暗部渐变色带。

use crate::config::HdrToneMapAlgo;

/// 当前视频流实时探测到的 HDR 传输特性。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HdrSignalKind {
    #[default]
    Sdr,
    Hdr10Pq,
    Hlg,
}

impl HdrSignalKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Hdr10Pq,
            2 => Self::Hlg,
            _ => Self::Sdr,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sdr => "SDR",
            Self::Hdr10Pq => "HDR10 (PQ)",
            Self::Hlg => "HLG",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Sdr => "SDR",
            Self::Hdr10Pq => "HDR10",
            Self::Hlg => "HLG",
        }
    }

    pub fn is_hdr(self) -> bool {
        !matches!(self, Self::Sdr)
    }
}

/// HDR 亮度映射运行参数（同时同步至 GPU `register(b2)` 与原生截图后处理）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HdrToneMapParams {
    pub algo: HdrToneMapAlgo,
    pub target_nits: f32,
    pub source_peak: f32,
}

impl Default for HdrToneMapParams {
    fn default() -> Self {
        Self {
            algo: HdrToneMapAlgo::Bt2390,
            target_nits: 120.0,
            source_peak: 1000.0,
        }
    }
}

const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = (2523.0 / 4096.0) * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = (2413.0 / 4096.0) * 32.0;
const PQ_C3: f32 = (2392.0 / 4096.0) * 32.0;

#[inline]
pub fn pq_oetf(nits: f32) -> f32 {
    let y = (nits / 10000.0).clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

#[inline]
pub fn pq_eotf(e: f32) -> f32 {
    let p = e.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    let num = (p - PQ_C1).max(0.0);
    let den = (PQ_C2 - PQ_C3 * p).max(1e-6);
    (num / den).powf(1.0 / PQ_M1) * 10000.0
}

#[inline]
fn inverse_hlg_ch(x: f32) -> f32 {
    const A: f32 = 0.17883277;
    const B: f32 = 0.28466892;
    const C: f32 = 0.55991073;
    let v = x.clamp(0.0, 1.0);
    if v <= 0.5 {
        v * v * 4.0
    } else {
        ((v - C) / A).exp() + B
    }
}

#[inline]
fn hlg_to_nits(r: f32, g: f32, b: f32) -> [f32; 3] {
    let lr = inverse_hlg_ch(r);
    let lg = inverse_hlg_ch(g);
    let lb = inverse_hlg_ch(b);
    let ys = (2000.0 * (0.2627 * lr + 0.6780 * lg + 0.0593 * lb)).max(0.0);
    let gain = if ys > 1e-6 { ys.powf(0.200) } else { 0.0 };
    [lr * gain, lg * gain, lb * gain]
}

#[inline]
fn hable_curve(x: f32) -> f32 {
    const A: f32 = 0.15;
    const B: f32 = 0.50;
    const C: f32 = 0.10;
    const D: f32 = 0.20;
    const E: f32 = 0.02;
    const F: f32 = 0.30;
    ((x * (A * x + C * B) + D * E) / (x * (A * x + B) + D * F)) - E / F
}

#[inline]
fn aces_curve(x: f32) -> f32 {
    let num = x * (2.51 * x + 0.03);
    let den = x * (2.43 * x + 0.59) + 0.14;
    (num / den).clamp(0.0, 1.0)
}

#[inline]
fn srgb_oetf(v: f32) -> f32 {
    let x = v.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// 将单个线性 BT.2020 (nits) 像素按指定算法映射为 BT.709 sRGB `[0.0..=1.0]`。
#[inline]
pub fn tonemap_nits_to_srgb(nits: [f32; 3], params: HdrToneMapParams) -> [f32; 3] {
    let r = nits[0].max(0.0);
    let g = nits[1].max(0.0);
    let b = nits[2].max(0.0);

    let dst_peak = params.target_nits.clamp(60.0, 350.0);
    let src_peak = params.source_peak.clamp(dst_peak + 50.0, 10000.0);

    // BT.2020 亮度 + MaxRGB 混合指标，兼顾自然肤色与防止纯色高光过曝断层
    let luma = 0.2627 * r + 0.6780 * g + 0.0593 * b;
    let maxc = r.max(g).max(b);
    let sig = (luma + (maxc - luma) * 0.25).max(1e-6);

    let ratio = match params.algo {
        HdrToneMapAlgo::Off => 1.0 / dst_peak,
        HdrToneMapAlgo::Bt2390 => {
            let lw = pq_oetf(src_peak).max(1e-5);
            let max_lum = (pq_oetf(dst_peak) / lw).clamp(0.05, 0.999);
            let ks = (1.5 * max_lum - 0.5).clamp(0.0, 0.99);
            let e1 = (pq_oetf(sig) / lw).clamp(0.0, 1.0);
            let e2 = if e1 < ks {
                e1
            } else {
                let t = ((e1 - ks) / (1.0 - ks).max(1e-5)).clamp(0.0, 1.0);
                let t2 = t * t;
                let t3 = t2 * t;
                (2.0 * t3 - 3.0 * t2 + 1.0) * ks
                    + (t3 - 2.0 * t2 + t) * (1.0 - ks)
                    + (-2.0 * t3 + 3.0 * t2) * max_lum
            };
            let mapped_sig = pq_eotf(e2 * lw);
            mapped_sig / (sig * dst_peak)
        }
        HdrToneMapAlgo::Mobius => {
            let x = sig / dst_peak;
            let peak = (src_peak / dst_peak).max(1.2);
            let j = 0.30f32;
            let mapped = if x <= j {
                x
            } else {
                let a = -j * j * (peak - 1.0) / (j * j - 2.0 * j + peak);
                let b_coef = (j * j - 2.0 * j * peak + peak) / (peak - 1.0).max(1e-4);
                let m = (b_coef * b_coef + 2.0 * b_coef * j + j * j) / (b_coef - a).max(1e-4);
                m * (x + a) / (x + b_coef).max(1e-4)
            };
            mapped / sig
        }
        HdrToneMapAlgo::Aces => {
            let x = sig / dst_peak;
            let peak = (src_peak / dst_peak).max(1.2);
            let white = aces_curve(peak * 0.8).max(1e-4);
            let mapped = aces_curve(x * 0.8) / white;
            mapped / sig
        }
        HdrToneMapAlgo::Reinhard => {
            let x = sig / dst_peak;
            let peak = (src_peak / dst_peak).max(1.2);
            let inv_p2 = 1.0 / (peak * peak);
            let mapped = x * (1.0 + x * inv_p2) / (1.0 + x);
            mapped / sig
        }
        HdrToneMapAlgo::Hable => {
            let x = sig / dst_peak;
            let peak = (src_peak / dst_peak).max(1.2);
            let white = hable_curve(peak * 2.0).max(1e-4);
            let mapped = (hable_curve(x * 2.0) / white).max(0.0);
            mapped / sig
        }
    };

    let m2020 = [r * ratio, g * ratio, b * ratio];
    // BT.2020 → BT.709 线性矩阵 + 沿亮度轴柔和色域去饱和，杜绝负值硬裁引起的紫边/偏色
    let luma_m = 0.2627 * m2020[0] + 0.6780 * m2020[1] + 0.0593 * m2020[2];
    let mut c709 = [
        1.6604910 * m2020[0] - 0.5876411 * m2020[1] - 0.0728499 * m2020[2],
        -0.1245505 * m2020[0] + 1.1328999 * m2020[1] - 0.0083494 * m2020[2],
        -0.0181508 * m2020[0] - 0.1005789 * m2020[1] + 1.1187297 * m2020[2],
    ];
    let min_c = c709[0].min(c709[1]).min(c709[2]);
    if min_c < 0.0 && luma_m > 1e-5 {
        let t = (luma_m / (luma_m - min_c)).clamp(0.0, 1.0);
        c709[0] = luma_m + (c709[0] - luma_m) * t;
        c709[1] = luma_m + (c709[1] - luma_m) * t;
        c709[2] = luma_m + (c709[2] - luma_m) * t;
    }

    [srgb_oetf(c709[0]), srgb_oetf(c709[1]), srgb_oetf(c709[2])]
}

/// 确定性极速哈希（用于生成 TPDF 三角抖动噪声，避免 8-bit 暗部色带）。
#[inline]
fn hash_u32(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x & 0x00FF_FFFF) as f32 / 16777216.0
}

/// 原地将 VLC 原生截出的 Raw PQ / HLG RGBA8 缓冲映射为电影级 BT.709 sRGB。
pub fn tonemap_rgba8_inplace(
    rgba: &mut [u8],
    width: u32,
    kind: HdrSignalKind,
    params: HdrToneMapParams,
) {
    if !kind.is_hdr() || params.algo == HdrToneMapAlgo::Off {
        return;
    }

    // 预计算 256 项 PQ EOTF 查表（4K 830 万像素下省去 2500 万次 powf，提速 ~8×）
    let mut pq_lut = [0.0f32; 256];
    if kind == HdrSignalKind::Hdr10Pq {
        for (i, slot) in pq_lut.iter_mut().enumerate() {
            *slot = pq_eotf(i as f32 / 255.0);
        }
    }

    let w = width.max(1) as usize;
    for (idx, px) in rgba.chunks_exact_mut(4).enumerate() {
        // 跳过纯黑黑边像素，极速快通
        if px[0] == 0 && px[1] == 0 && px[2] == 0 {
            continue;
        }
        let nits = match kind {
            HdrSignalKind::Hdr10Pq => [
                pq_lut[px[0] as usize],
                pq_lut[px[1] as usize],
                pq_lut[px[2] as usize],
            ],
            HdrSignalKind::Hlg => hlg_to_nits(
                px[0] as f32 / 255.0,
                px[1] as f32 / 255.0,
                px[2] as f32 / 255.0,
            ),
            HdrSignalKind::Sdr => continue,
        };
        let out = tonemap_nits_to_srgb(nits, params);
        // 轻量 TPDF 三角抖动（±0.5 LSB），显著柔化 8-bit 暗部过渡
        let x = (idx % w) as u32;
        let y = (idx / w) as u32;
        let seed = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263);
        let dither = hash_u32(seed) - hash_u32(seed.wrapping_add(1));

        px[0] = (out[0] * 255.0 + 0.5 + dither * 0.5).clamp(0.0, 255.0) as u8;
        px[1] = (out[1] * 255.0 + 0.5 + dither * 0.5).clamp(0.0, 255.0) as u8;
        px[2] = (out[2] * 255.0 + 0.5 + dither * 0.5).clamp(0.0, 255.0) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pq_roundtrip_is_accurate() {
        for nits in [0.0f32, 10.0, 100.0, 203.0, 1000.0, 4000.0, 10000.0] {
            let e = pq_oetf(nits);
            let back = pq_eotf(e);
            assert!(
                (back - nits).abs() <= nits * 0.002 + 0.05,
                "nits={nits} e={e} back={back}"
            );
        }
    }

    #[test]
    fn all_algorithms_are_monotonic_and_bounded() {
        for algo in [
            HdrToneMapAlgo::Bt2390,
            HdrToneMapAlgo::Mobius,
            HdrToneMapAlgo::Aces,
            HdrToneMapAlgo::Reinhard,
            HdrToneMapAlgo::Hable,
        ] {
            let params = HdrToneMapParams {
                algo,
                target_nits: 120.0,
                source_peak: 1000.0,
            };
            let mut prev = -1.0f32;
            for &nits in &[0.0f32, 5.0, 20.0, 80.0, 150.0, 400.0, 1000.0, 4000.0] {
                let rgb = tonemap_nits_to_srgb([nits, nits, nits], params);
                assert!(rgb[0] >= 0.0 && rgb[0] <= 1.0);
                assert!(
                    rgb[0] + 1e-4 >= prev,
                    "{algo:?} non-monotonic at {nits}: prev={prev} cur={}",
                    rgb[0]
                );
                prev = rgb[0];
            }
            // 中灰 100 nits 不应被压得过暗（> 0.65）
            let mid = tonemap_nits_to_srgb([100.0, 100.0, 100.0], params);
            assert!(
                mid[0] > 0.65,
                "{algo:?} mapped 100 nits too dark: {}",
                mid[0]
            );
        }
    }

    #[test]
    fn tonemap_rgba8_restores_gray_pq_pixel() {
        // 100 nits PQ 编码大约 0.508 → 130/255，原图看起来发灰；映射后应显著提亮至 > 200
        let v = (pq_oetf(100.0) * 255.0).round() as u8;
        let mut buf = vec![v, v, v, 255];
        tonemap_rgba8_inplace(
            &mut buf,
            1,
            HdrSignalKind::Hdr10Pq,
            HdrToneMapParams::default(),
        );
        assert!(buf[0] > 200, "expected bright SDR white, got {}", buf[0]);
        assert_eq!(buf[3], 255);
    }
}
