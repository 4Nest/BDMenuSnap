//! 纯 Rust 离线无损 HDMV IGS 菜单解析与批量导出引擎。
//! - 流式早停提取 M2TS (PID 0x1400) 首个完整 Display Set，避免误读 30GB+ in-mux 正片
//! - 自动识别 4K UHD HDR10 (PQ) / HLG 背景流并调用 ffmpeg zscale+tonemap 转为准确 BT.709 SDR
//! - 多时间点智能避黑抽帧，过滤纯透明占位初始化页（如 Page 0 隐藏跳转页）
//! - 支持取消令牌、结构化进度与可选纯透明 IGS 覆盖层 PNG 输出

use image::{imageops, Rgba, RgbaImage};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[inline]
fn configure_hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[inline]
fn u16_be(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

#[inline]
fn u32_be(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// 根据画面高度自动选择 BT.709（HD/UHD）或 BT.601（SD）色彩矩阵。
fn ycbcr_to_rgba(y: u8, cr: u8, cb: u8, a: u8, bt709: bool) -> [u8; 4] {
    let yf = (y as f32 - 16.0) * (255.0 / 219.0);
    let cbf = (cb as f32 - 128.0) * (255.0 / 224.0);
    let crf = (cr as f32 - 128.0) * (255.0 / 224.0);
    let (r, g, b) = if bt709 {
        (
            yf + 1.5748 * crf,
            yf - 0.187324 * cbf - 0.468124 * crf,
            yf + 1.8556 * cbf,
        )
    } else {
        (
            yf + 1.402 * crf,
            yf - 0.344136 * cbf - 0.714136 * crf,
            yf + 1.772 * cbf,
        )
    };
    [
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
        a,
    ]
}

/// 将 4K UHD HDR10 (BT.2020 ST.2084 PQ) 编码的 IGS 调色板逆映射为 BT.709 SDR 色彩。
fn ycbcr_bt2020_pq_to_sdr_rgba(y: u8, cr: u8, cb: u8, a: u8) -> [u8; 4] {
    let yf = ((y as f32 - 16.0) / 219.0).clamp(0.0, 1.0);
    let cbf = ((cb as f32 - 128.0) / 224.0).clamp(-0.5, 0.5);
    let crf = ((cr as f32 - 128.0) / 224.0).clamp(-0.5, 0.5);

    // BT.2020 NCL YCbCr -> 非线性 PQ RGB
    let r_pq = (yf + 1.4746 * crf).clamp(0.0, 1.0);
    let g_pq = (yf - 0.164553 * cbf - 0.571353 * crf).clamp(0.0, 1.0);
    let b_pq = (yf + 1.8814 * cbf).clamp(0.0, 1.0);

    // ST.2084 PQ EOTF -> 绝对亮度（nits / 100.0 作为 SDR 100-nit 参考白）
    let pq_to_lin = |v: f32| -> f32 {
        const M1: f32 = 2610.0 / 16384.0;
        const M2: f32 = 2523.0 / 4096.0 * 128.0;
        const C1: f32 = 3424.0 / 4096.0;
        const C2: f32 = 2413.0 / 4096.0 * 32.0;
        const C3: f32 = 2392.0 / 4096.0 * 32.0;
        let vp = v.max(0.0).powf(1.0 / M2);
        let num = (vp - C1).max(0.0);
        let den = (C2 - C3 * vp).max(1e-6);
        (num / den).powf(1.0 / M1) * 100.0 // 10000 nits / 100 nits reference
    };

    let rl = pq_to_lin(r_pq);
    let gl = pq_to_lin(g_pq);
    let bl = pq_to_lin(b_pq);

    // BT.2020 -> BT.709 线性色域矩阵
    let r709 = (1.6605 * rl - 0.5876 * gl - 0.0728 * bl).max(0.0);
    let g709 = (-0.1246 * rl + 1.1329 * gl - 0.0083 * bl).max(0.0);
    let b709 = (-0.0182 * rl - 0.1006 * gl + 1.1187 * bl).max(0.0);

    // 温和曝光压缩（适配 100~200 nits 蓝光菜单 UI 锚点，确保白色/红色饱满通透）
    let tm = |x: f32| -> f32 {
        let s = x / (1.0 + x * 0.22);
        let clamped = s.clamp(0.0, 1.0);
        // sRGB / BT.709 OETF
        if clamped <= 0.0031308 {
            12.92 * clamped
        } else {
            1.055 * clamped.powf(1.0 / 2.4) - 0.055
        }
    };

    [
        (tm(r709) * 255.0).round().clamp(0.0, 255.0) as u8,
        (tm(g709) * 255.0).round().clamp(0.0, 255.0) as u8,
        (tm(b709) * 255.0).round().clamp(0.0, 255.0) as u8,
        a,
    ]
}

fn decode_pds(payload: &[u8], bt709: bool, hdr_pq: bool) -> [[u8; 4]; 256] {
    let mut pal = [[0u8; 4]; 256];
    let mut p = 2usize;
    while p + 5 <= payload.len() {
        let eid = payload[p] as usize;
        let (y, cr, cb, a) = (payload[p + 1], payload[p + 2], payload[p + 3], payload[p + 4]);
        pal[eid] = if hdr_pq {
            ycbcr_bt2020_pq_to_sdr_rgba(y, cr, cb, a)
        } else {
            ycbcr_to_rgba(y, cr, cb, a, bt709)
        };
        p += 5;
    }
    pal
}

fn pds_looks_like_hdr_pq(payload: &[u8]) -> bool {
    let mut max_y = 0u8;
    let mut visible_entries = 0usize;
    let mut p = 2usize;
    while p + 5 <= payload.len() {
        let y = payload[p + 1];
        let a = payload[p + 4];
        if a >= 32 {
            visible_entries += 1;
            if y > max_y {
                max_y = y;
            }
        }
        p += 5;
    }
    // HDR10 UHD 蓝光菜单 UI 通常将白电平压在 100~200 nits（PQ Y ≈ 110..158），极少超过 175
    visible_entries >= 4 && max_y > 60 && max_y <= 175
}

fn decode_rle(rle: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut img = vec![0u8; w.saturating_mul(h)];
    let (mut x, mut y, mut i) = (0usize, 0usize, 0usize);
    let n = rle.len();
    while i < n && y < h {
        let b = rle[i];
        i += 1;
        if b != 0 {
            if x < w {
                img[y * w + x] = b;
            }
            x += 1;
        } else {
            if i >= n {
                break;
            }
            let b2 = rle[i];
            i += 1;
            if b2 == 0 {
                x = 0;
                y += 1;
            } else {
                match b2 >> 6 {
                    0 => x += (b2 & 0x3F) as usize,
                    1 => {
                        if i >= n {
                            break;
                        }
                        x += (((b2 & 0x3F) as usize) << 8) | (rle[i] as usize);
                        i += 1;
                    }
                    2 => {
                        if i >= n {
                            break;
                        }
                        let cnt = (b2 & 0x3F) as usize;
                        let col = rle[i];
                        i += 1;
                        let end = (x + cnt).min(w);
                        if x < end {
                            img[y * w + x..y * w + end].fill(col);
                        }
                        x += cnt;
                    }
                    _ => {
                        if i + 1 >= n {
                            break;
                        }
                        let cnt = (((b2 & 0x3F) as usize) << 8) | (rle[i] as usize);
                        let col = rle[i + 1];
                        i += 2;
                        let end = (x + cnt).min(w);
                        if x < end {
                            img[y * w + x..y * w + end].fill(col);
                        }
                        x += cnt;
                    }
                }
            }
        }
    }
    img
}

/// 返回 (igs_pid, is_in_mux)
fn parse_clpi_igs_info(path: &Path) -> Option<(u16, bool)> {
    let data = fs::read(path).ok()?;
    if data.len() < 64 || &data[..4] != b"HDMV" {
        return None;
    }
    let prog_off = u32_be(&data, 12) as usize;
    if prog_off + 6 > data.len() {
        return None;
    }
    let mut o = prog_off + 5;
    let num_progs = data[o] as usize;
    o += 1;
    let mut ig_pid = None;
    let mut has_vid = false;

    for _ in 0..num_progs {
        o += 6;
        if o + 2 > data.len() {
            break;
        }
        let num_streams = data[o] as usize;
        o += 2;
        for _ in 0..num_streams {
            if o + 3 > data.len() {
                break;
            }
            let pid = u16_be(&data, o);
            o += 2;
            let clen = data[o] as usize;
            o += 1;
            if o < data.len() {
                match data[o] {
                    0x91 if ig_pid.is_none() => ig_pid = Some(pid),
                    0x02 | 0x1B | 0x20 | 0x24 | 0xEA => has_vid = true,
                    _ => {}
                }
            }
            o += clen;
        }
    }
    ig_pid.map(|pid| (pid, has_vid))
}

fn map_igs_to_bg_clips(bdmv_dir: &Path) -> HashMap<String, Vec<String>> {
    let mut mapping: HashMap<String, Vec<String>> = HashMap::new();
    let mpls_dir = bdmv_dir.join("PLAYLIST");
    let Ok(rd) = fs::read_dir(&mpls_dir) else {
        return mapping;
    };
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    files.sort();

    for path in files {
        let is_mpls = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("mpls"))
            .unwrap_or(false);
        if !is_mpls {
            continue;
        }
        let Ok(data) = fs::read(&path) else {
            continue;
        };
        if data.len() < 32 || &data[..4] != b"MPLS" {
            continue;
        }
        let pl_off = u32_be(&data, 8) as usize;
        if pl_off + 10 > data.len() {
            continue;
        }
        let mut o = pl_off + 6;
        let num_pi = u16_be(&data, o) as usize;
        let num_sp = u16_be(&data, o + 2) as usize;
        o += 4;

        let mut ig_refs: Vec<(String, Option<usize>)> = Vec::new();
        let mut ok_parse = true;
        for _ in 0..num_pi {
            if o + 2 > data.len() {
                ok_parse = false;
                break;
            }
            let pi_len = u16_be(&data, o) as usize;
            o += 2;
            let pi_end = o + pi_len;
            if pi_end > data.len() || o + 36 > pi_end {
                ok_parse = false;
                break;
            }
            let clip = String::from_utf8_lossy(&data[o..o + 5]).to_string();
            let is_ma = (data[o + 11] >> 4) & 1;
            let mut p = o + 32;
            if is_ma != 0 {
                let na = data[p] as usize;
                p += 2 + na.saturating_sub(1) * 10;
            }
            p += 4;
            if p + 12 > pi_end {
                o = pi_end;
                continue;
            }
            let counts = [
                data[p] as usize,
                data[p + 1] as usize,
                data[p + 2] as usize,
                data[p + 3] as usize,
            ];
            p += 12;
            for (k_idx, cnt) in counts.iter().enumerate() {
                for _ in 0..*cnt {
                    if p + 2 > pi_end {
                        break;
                    }
                    let el = data[p] as usize;
                    let et = data[p + 1];
                    let sp = if et == 2 && p + 2 < pi_end {
                        Some(data[p + 2] as usize)
                    } else {
                        None
                    };
                    p += 1 + el;
                    if p >= pi_end {
                        break;
                    }
                    let al = data[p] as usize;
                    p += 1 + al;
                    if k_idx == 3 {
                        ig_refs.push((clip.clone(), sp));
                    }
                }
            }
            o = pi_end;
        }
        if !ok_parse {
            continue;
        }

        let mut subpath_clips: HashMap<usize, Vec<String>> = HashMap::new();
        for sp_idx in 0..num_sp {
            if o + 4 > data.len() {
                break;
            }
            let sp_len = u32_be(&data, o) as usize;
            o += 4;
            let sp_end = o + sp_len;
            if sp_end > data.len() || o + 6 > sp_end {
                break;
            }
            let nspi = data[o + 5] as usize;
            let mut p = o + 6;
            let mut clips = Vec::new();
            for _ in 0..nspi {
                if p + 2 > sp_end {
                    break;
                }
                let sl = u16_be(&data, p) as usize;
                p += 2;
                if p + 5 <= sp_end {
                    clips.push(String::from_utf8_lossy(&data[p..p + 5]).to_string());
                }
                p += sl;
            }
            subpath_clips.insert(sp_idx, clips);
            o = sp_end;
        }

        for (main_clip, sp_opt) in ig_refs {
            match sp_opt {
                None => {
                    let entry = mapping.entry(main_clip.clone()).or_default();
                    if !entry.contains(&main_clip) {
                        entry.push(main_clip);
                    }
                }
                Some(sp_idx) => {
                    if let Some(ig_clips) = subpath_clips.get(&sp_idx) {
                        for ig_c in ig_clips {
                            let entry = mapping.entry(ig_c.clone()).or_default();
                            if !entry.contains(&main_clip) {
                                entry.push(main_clip.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    mapping
}

struct IgsData {
    width: u32,
    height: u32,
    ics_body: Vec<u8>,
    pds_raw: HashMap<u8, Vec<u8>>,
    ods_dim: HashMap<u16, (u32, u32)>,
    ods_rle: HashMap<u16, Vec<u8>>,
}

/// 增量解析单个完整 PES 包中的 IGS 段；返回 true 表示遇到 `0x80` End-of-Display-Set 且已凑齐完整首屏定义。
fn feed_pes(
    pes: &[u8],
    ics_hdr: &mut Option<[u8; 8]>,
    ics_body: &mut Vec<u8>,
    pds_raw: &mut HashMap<u8, Vec<u8>>,
    ods_dim: &mut HashMap<u16, (u32, u32)>,
    ods_rle: &mut HashMap<u16, Vec<u8>>,
) -> bool {
    if pes.len() < 9 || &pes[..3] != b"\x00\x00\x01" {
        return false;
    }
    let hdr_end = 9 + pes[8] as usize;
    if hdr_end > pes.len() {
        return false;
    }
    let pl = &pes[hdr_end..];
    let mut p = 0usize;
    while p + 3 <= pl.len() {
        let st = pl[p];
        let sl = u16_be(pl, p + 1) as usize;
        if p + 3 + sl > pl.len() {
            break;
        }
        let sd = &pl[p + 3..p + 3 + sl];
        p += 3 + sl;
        match st {
            0x18 if sd.len() >= 9 => {
                if (sd[8] & 0x80) != 0 {
                    let mut h = [0u8; 8];
                    h.copy_from_slice(&sd[..8]);
                    *ics_hdr = Some(h);
                    ics_body.clear();
                }
                ics_body.extend_from_slice(&sd[9..]);
            }
            0x14 if sd.len() >= 2 => {
                pds_raw.insert(sd[0], sd.to_vec());
            }
            0x15 if sd.len() >= 4 => {
                let oid = u16_be(sd, 0);
                let seq = sd[3];
                if (seq & 0x80) != 0 && sd.len() >= 11 {
                    ods_dim.insert(oid, (u16_be(sd, 7) as u32, u16_be(sd, 9) as u32));
                    ods_rle.insert(oid, sd[11..].to_vec());
                } else {
                    ods_rle.entry(oid).or_default().extend_from_slice(&sd[4..]);
                }
            }
            0x80 => {
                if ics_hdr.is_some() && !ics_body.is_empty() && (!ods_dim.is_empty() || !pds_raw.is_empty()) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 流式早停提取 M2TS 中的首个完整 IGS Display Set，避免扫描几十 GB 的 in-mux 正片。
fn extract_igs(m2ts_path: &Path, target_pid: u16, cancel: Option<&AtomicBool>) -> Option<IgsData> {
    let mut f = File::open(m2ts_path).ok()?;
    let mut cur: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 192 * 1024];

    let mut ics_hdr: Option<[u8; 8]> = None;
    let mut ics_body: Vec<u8> = Vec::new();
    let mut pds_raw: HashMap<u8, Vec<u8>> = HashMap::new();
    let mut ods_dim: HashMap<u16, (u32, u32)> = HashMap::new();
    let mut ods_rle: HashMap<u16, Vec<u8>> = HashMap::new();

    let mut finished_ds = false;
    let mut bytes_read_total = 0u64;
    // 防御上限：如果超大 in-mux 正片读过 256MB 仍无任何 IG 包则停止
    const MAX_SCAN_WITHOUT_IG: u64 = 256 * 1024 * 1024;

    'read_loop: loop {
        if let Some(c) = cancel {
            if c.load(Ordering::Relaxed) {
                return None;
            }
        }
        let n = f.read(&mut buf).ok()?;
        if n < 192 {
            break;
        }
        bytes_read_total += n as u64;
        let usable = n - (n % 192);
        for pkt in buf[..usable].chunks_exact(192) {
            if pkt[4] != 0x47 {
                continue;
            }
            let pid = (((pkt[5] & 0x1F) as u16) << 8) | (pkt[6] as u16);
            if pid != target_pid {
                continue;
            }
            let pusi = (pkt[5] >> 6) & 1;
            let afc = (pkt[7] >> 4) & 3;
            let pos = 8 + if afc == 2 || afc == 3 { 1 + pkt[8] as usize } else { 0 };
            if (afc == 1 || afc == 3) && pos < 192 {
                if pusi != 0 {
                    if !cur.is_empty() {
                        if feed_pes(&cur, &mut ics_hdr, &mut ics_body, &mut pds_raw, &mut ods_dim, &mut ods_rle) {
                            finished_ds = true;
                            break 'read_loop;
                        }
                        cur.clear();
                    }
                    cur.extend_from_slice(&pkt[pos..]);
                } else {
                    cur.extend_from_slice(&pkt[pos..]);
                }
            }
        }
        if ics_hdr.is_none() && bytes_read_total >= MAX_SCAN_WITHOUT_IG {
            break;
        }
    }

    if !finished_ds && !cur.is_empty() {
        let _ = feed_pes(&cur, &mut ics_hdr, &mut ics_body, &mut pds_raw, &mut ods_dim, &mut ods_rle);
    }

    let hdr = ics_hdr?;
    let width = u16_be(&hdr, 0) as u32;
    let height = u16_be(&hdr, 2) as u32;

    Some(IgsData {
        width,
        height,
        ics_body,
        pds_raw,
        ods_dim,
        ods_rle,
    })
}

struct IcsBtn {
    id: u16,
    x: u32,
    y: u32,
    n_obj: u16,
    s_obj: u16,
}

struct IcsBog {
    def_valid: u16,
    btns: Vec<IcsBtn>,
}

struct IcsPage {
    id: u8,
    def_sel: u16,
    pal_id: u8,
    bogs: Vec<IcsBog>,
}

fn skip_effect_seq(data: &[u8], mut o: usize) -> Option<usize> {
    let nw = *data.get(o)? as usize;
    o += 1 + nw * 9;
    let ne = *data.get(o)? as usize;
    o += 1;
    for _ in 0..ne {
        o += 4;
        let nco = *data.get(o)? as usize;
        o += 1;
        for _ in 0..nco {
            let cr = *data.get(o + 3)?;
            o += 8 + if (cr & 0x80) != 0 { 8 } else { 0 };
        }
    }
    Some(o)
}

fn parse_ics(body: &[u8]) -> Option<(bool, Vec<IcsPage>)> {
    let mut o = 3usize;
    let flags = *body.get(o)?;
    o += 1;
    if (flags >> 7) == 0 {
        o += 10;
    }
    o += 3; // user_timeout
    let npages = *body.get(o)? as usize;
    o += 1;
    let mut pages = Vec::with_capacity(npages);
    for _ in 0..npages {
        let p_id = *body.get(o)?;
        o += 10;
        o = skip_effect_seq(body, o)?;
        o = skip_effect_seq(body, o)?;
        if o + 7 > body.len() {
            return None;
        }
        let def_sel = u16_be(body, o + 1);
        let pal_id = body[o + 5];
        let nbogs = body[o + 6] as usize;
        o += 7;
        let mut bogs = Vec::with_capacity(nbogs);
        for _ in 0..nbogs {
            if o + 3 > body.len() {
                return None;
            }
            let def_valid = u16_be(body, o);
            let nb = body[o + 2] as usize;
            o += 3;
            let mut btns = Vec::with_capacity(nb);
            for _ in 0..nb {
                if o + 35 > body.len() {
                    return None;
                }
                let id = u16_be(body, o);
                let x = u16_be(body, o + 5) as u32;
                let y = u16_be(body, o + 7) as u32;
                let n_obj = u16_be(body, o + 17);
                let s_obj = u16_be(body, o + 23);
                let nc = u16_be(body, o + 33) as usize;
                o += 35 + nc * 12;
                btns.push(IcsBtn {
                    id,
                    x,
                    y,
                    n_obj,
                    s_obj,
                });
            }
            bogs.push(IcsBog { def_valid, btns });
        }
        pages.push(IcsPage {
            id: p_id,
            def_sel,
            pal_id,
            bogs,
        });
    }
    Some(((flags >> 6) & 1 != 0, pages))
}

/// 探测背景 m2ts 是否采用 HDR10/HLG 及其总时长（秒）。
fn probe_video_info(m2ts: &Path) -> (bool, f64) {
    let mut cmd = Command::new("ffprobe");
    let out = configure_hidden(&mut cmd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=color_transfer:format=duration",
            "-of",
            "default=noprint_wrappers=1",
            &m2ts.to_string_lossy(),
        ])
        .output();
    let mut is_hdr = false;
    let mut dur = 0.0f64;
    if let Ok(o) = out {
        if o.status.success() {
            let s = String::from_utf8_lossy(&o.stdout);
            for line in s.lines() {
                let l = line.trim();
                if let Some(v) = l.strip_prefix("color_transfer=") {
                    let vl = v.to_ascii_lowercase();
                    if vl.contains("smpte2084") || vl.contains("arib-std-b67") {
                        is_hdr = true;
                    }
                } else if let Some(v) = l.strip_prefix("duration=") {
                    if let Ok(d) = v.parse::<f64>() {
                        if d.is_finite() && d > 0.0 {
                            dur = d;
                        }
                    }
                }
            }
        }
    }
    (is_hdr, dur)
}

/// 计算采样帧平均亮度（0..255），用于避开菜单开头全黑淡入帧。
fn mean_luma(img: &RgbaImage) -> f32 {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return 0.0;
    }
    let step_x = (w / 64).max(1);
    let step_y = (h / 36).max(1);
    let mut sum = 0.0f64;
    let mut cnt = 0u64;
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let p = img.get_pixel(x, y);
            sum += 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64;
            cnt += 1;
            x += step_x;
        }
        y += step_y;
    }
    if cnt == 0 {
        0.0
    } else {
        (sum / cnt as f64) as f32
    }
}

fn run_ffmpeg_frame(m2ts: &Path, ss: &str, tmp: &Path, hdr_vf: Option<&str>) -> Option<RgbaImage> {
    let mut cmd = Command::new("ffmpeg");
    configure_hidden(&mut cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args(["-y", "-hide_banner", "-loglevel", "error", "-ss", ss, "-i"])
        .arg(m2ts)
        .args(["-map", "0:v:0", "-frames:v", "1"]);
    if let Some(vf) = hdr_vf {
        cmd.args(["-vf", vf]);
    }
    cmd.arg(tmp);
    let st = cmd.status().ok()?;
    if st.success() && tmp.is_file() && fs::metadata(tmp).map(|m| m.len()).unwrap_or(0) > 0 {
        if let Ok(dyn_img) = image::open(tmp) {
            let _ = fs::remove_file(tmp);
            return Some(dyn_img.to_rgba8());
        }
    }
    let _ = fs::remove_file(tmp);
    None
}

/// 检测本机 `ffmpeg` 是否编入 GPU `libplacebo` 滤镜（结果进程内缓存）。
pub fn ffmpeg_has_libplacebo() -> bool {
    static HAS_PL: OnceLock<bool> = OnceLock::new();
    *HAS_PL.get_or_init(|| {
        let mut cmd = Command::new("ffmpeg");
        configure_hidden(&mut cmd)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .args(["-hide_banner", "-filters"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("libplacebo"))
            .unwrap_or(false)
    })
}

fn build_libplacebo_vf() -> String {
    let params = crate::d3d11_spu_fix::get_hdr_tonemap_params();
    let tm = match params.algo {
        crate::config::HdrToneMapAlgo::Bt2390 => "bt.2390",
        crate::config::HdrToneMapAlgo::Mobius => "mobius",
        crate::config::HdrToneMapAlgo::Aces => "spline",
        crate::config::HdrToneMapAlgo::Reinhard => "reinhard",
        crate::config::HdrToneMapAlgo::Hable => "hable",
        crate::config::HdrToneMapAlgo::Off => "bt.2390",
    };
    format!(
        "libplacebo=tonemapping={tm}:peak_detect=true:gamut_mode=perceptual:colorspace=bt709:color_primaries=bt709:color_trc=bt709,format=rgb24"
    )
}

fn extract_bg_frame(m2ts: &Path, width: u32, height: u32, hdr_tonemap: bool) -> (Option<RgbaImage>, bool) {
    if !m2ts.is_file() {
        return (None, false);
    }
    let tmp = std::env::temp_dir().join(format!(
        "bdms_bg_{}_{}.png",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));

    let (is_hdr, duration) = probe_video_info(m2ts);
    let placebo_vf = if is_hdr && hdr_tonemap && ffmpeg_has_libplacebo() {
        Some(build_libplacebo_vf())
    } else {
        None
    };
    let zscale_vf = if is_hdr && hdr_tonemap {
        // 回退路径：r=pc 输出 Full Range RGB，避免 limited range 压缩发灰
        Some("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=pc,format=rgb24")
    } else {
        None
    };

    // 长动态背景菜单优先跳过前几秒片头转场烟雾/淡入
    let mut seek_points: Vec<String> = Vec::new();
    if duration >= 20.0 {
        seek_points.push(format!("{:.1}", (duration * 0.22).clamp(8.0, 18.0)));
    }
    seek_points.push("3.0".to_string());
    if duration >= 10.0 {
        seek_points.push("8.0".to_string());
    }
    seek_points.push("1.0".to_string());
    seek_points.push("0".to_string());

    let mut best: Option<(f32, RgbaImage)> = None;
    for ss in &seek_points {
        // 优先走 GPU libplacebo 滤镜；失败或不可用时平滑回退 zscale+tonemap -> 原生直出
        let mut frame = if let Some(ref vf) = placebo_vf {
            run_ffmpeg_frame(m2ts, ss, &tmp, Some(vf.as_str()))
        } else {
            None
        };
        if frame.is_none() && zscale_vf.is_some() {
            frame = run_ffmpeg_frame(m2ts, ss, &tmp, zscale_vf);
        }
        if frame.is_none() {
            frame = run_ffmpeg_frame(m2ts, ss, &tmp, None);
        }
        if let Some(img) = frame {
            let luma = mean_luma(&img);
            if luma >= 18.0 {
                best = Some((luma, img));
                break;
            }
            if best.as_ref().map(|(b, _)| luma > *b).unwrap_or(true) {
                best = Some((luma, img));
            }
        }
    }
    let _ = fs::remove_file(&tmp);

    let img_opt = best.map(|(_, mut rgba)| {
        if rgba.width() != width || rgba.height() != height {
            rgba = imageops::resize(&rgba, width, height, imageops::FilterType::Lanczos3);
        }
        rgba
    });
    (img_opt, is_hdr)
}

fn alpha_blend_onto(
    dst: &mut RgbaImage,
    src_idx: &[u8],
    sw: u32,
    sh: u32,
    pal: &[[u8; 4]; 256],
    ox: u32,
    oy: u32,
) {
    let (dw, dh) = dst.dimensions();
    for sy in 0..sh {
        let dy = oy + sy;
        if dy >= dh {
            break;
        }
        for sx in 0..sw {
            let dx = ox + sx;
            if dx >= dw {
                break;
            }
            let c = pal[src_idx[(sy * sw + sx) as usize] as usize];
            let sa = c[3] as u32;
            if sa == 0 {
                continue;
            }
            let p = dst.get_pixel_mut(dx, dy);
            if sa == 255 {
                *p = Rgba(c);
            } else {
                let inv = 255 - sa;
                let da = p[3] as u32;
                let out_a = sa + (da * inv + 127) / 255;
                if out_a > 0 {
                    let r = (c[0] as u32 * sa + p[0] as u32 * da * inv / 255) / out_a;
                    let g = (c[1] as u32 * sa + p[1] as u32 * da * inv / 255) / out_a;
                    let b = (c[2] as u32 * sa + p[2] as u32 * da * inv / 255) / out_a;
                    *p = Rgba([
                        r.min(255) as u8,
                        g.min(255) as u8,
                        b.min(255) as u8,
                        out_a.min(255) as u8,
                    ]);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IgsClipSummary {
    pub clip_id: String,
    pub pid: u16,
    pub is_in_mux: bool,
    pub bg_clip: Option<String>,
    pub file_size: u64,
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// None 表示导出全部，Some(set) 仅导出指定 clip_id
    pub only_clips: Option<HashSet<String>>,
    /// 同时额外输出纯透明 IGS 覆盖层 PNG (`*_overlay.png`)
    pub export_overlay_only: bool,
    /// 对 4K UHD HDR10/HLG 背景启用 zscale+tonemap 转 SDR
    pub hdr_tonemap: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            only_clips: None,
            export_overlay_only: false,
            hdr_tonemap: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExportProgress {
    pub current: usize,
    pub total: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportedPage {
    pub clip_id: String,
    pub page_id: u8,
    pub is_popup: bool,
    pub bg_clip: Option<String>,
    pub file_path: PathBuf,
    pub overlay_path: Option<PathBuf>,
}

/// 快速毫秒级列出全盘所有含 IGS 的 Clip 清单与关联背景 Clip（供侧边栏按需筛选）。
pub fn scan_hdmv_igs_summary(bdmv_dir: &Path) -> Vec<IgsClipSummary> {
    let bdmv = if bdmv_dir.join("BDMV").is_dir() {
        bdmv_dir.join("BDMV")
    } else {
        bdmv_dir.to_path_buf()
    };
    let clpi_dir = bdmv.join("CLIPINF");
    let stream_dir = bdmv.join("STREAM");
    let Ok(rd) = fs::read_dir(&clpi_dir) else {
        return Vec::new();
    };
    let mut clpi_files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    clpi_files.sort();
    let bg_map = map_igs_to_bg_clips(&bdmv);

    let mut out = Vec::new();
    for p in clpi_files {
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("clpi"))
            .unwrap_or(false)
        {
            continue;
        }
        if let Some((pid, is_in_mux)) = parse_clpi_igs_info(&p) {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                let m2ts = stream_dir.join(format!("{stem}.m2ts"));
                let file_size = fs::metadata(&m2ts).map(|m| m.len()).unwrap_or(0);
                let bg_clip = bg_map.get(stem).and_then(|v| v.first()).cloned();
                out.push(IgsClipSummary {
                    clip_id: stem.to_string(),
                    pid,
                    is_in_mux,
                    bg_clip,
                    file_size,
                });
            }
        }
    }
    out
}

pub fn export_hdmv_menus_with_opts<F: FnMut(ExportProgress)>(
    bdmv_dir: &Path,
    out_dir: &Path,
    opts: &ExportOptions,
    cancel: Option<Arc<AtomicBool>>,
    mut progress: F,
) -> Result<Vec<ExportedPage>, String> {
    let bdmv = if bdmv_dir.join("BDMV").is_dir() {
        bdmv_dir.join("BDMV")
    } else {
        bdmv_dir.to_path_buf()
    };
    let clpi_dir = bdmv.join("CLIPINF");
    let stream_dir = bdmv.join("STREAM");
    if !clpi_dir.is_dir() {
        return Err(format!("无效的 BDMV 目录: {}", bdmv.display()));
    }
    fs::create_dir_all(out_dir).map_err(|e| format!("创建导出目录失败: {e}"))?;

    let mut igs_clips = scan_hdmv_igs_summary(&bdmv);
    if let Some(ref allow) = opts.only_clips {
        igs_clips.retain(|c| allow.contains(&c.clip_id));
    }
    let total = igs_clips.len().max(1);

    let mut bg_cache: HashMap<String, (Option<RgbaImage>, bool)> = HashMap::new();
    let mut results = Vec::new();

    for (idx, item) in igs_clips.into_iter().enumerate() {
        if let Some(ref c) = cancel {
            if c.load(Ordering::Relaxed) {
                return Err("已取消导出".to_string());
            }
        }

        let clip_id = item.clip_id;
        let m2ts = stream_dir.join(format!("{clip_id}.m2ts"));
        if !m2ts.is_file() {
            continue;
        }
        progress(ExportProgress {
            current: idx + 1,
            total,
            message: format!("解析 IGS {clip_id}.m2ts ({}/{total})", idx + 1),
        });
        let Some(igs) = extract_igs(&m2ts, item.pid, cancel.as_deref()) else {
            if cancel
                .as_ref()
                .map(|c| c.load(Ordering::Relaxed))
                .unwrap_or(false)
            {
                return Err("已取消导出".to_string());
            }
            continue;
        };
        let Some((is_popup, pages)) = parse_ics(&igs.ics_body) else {
            continue;
        };

        let mut decoded: HashMap<u16, (u32, u32, Vec<u8>)> = HashMap::new();
        for (&oid, &(w, h)) in &igs.ods_dim {
            if let Some(rle) = igs.ods_rle.get(&oid) {
                decoded.insert(oid, (w, h, decode_rle(rle, w as usize, h as usize)));
            }
        }

        if let Some(ref bg) = item.bg_clip {
            if !bg_cache.contains_key(bg) {
                progress(ExportProgress {
                    current: idx + 1,
                    total,
                    message: format!("抽取背景帧 {bg}.m2ts ({}/{total})", idx + 1),
                });
                let pair = extract_bg_frame(
                    &stream_dir.join(format!("{bg}.m2ts")),
                    igs.width,
                    igs.height,
                    opts.hdr_tonemap,
                );
                bg_cache.insert(bg.clone(), pair);
            }
        }
        let (bg_img, bg_is_hdr) = item
            .bg_clip
            .as_ref()
            .and_then(|k| bg_cache.get(k))
            .map(|(im, hdr)| (im.as_ref(), *hdr))
            .unwrap_or((None, false));

        // 结合背景 HDR10 特征解码 PDS 调色板（UHD HDR 菜单自动逆映射 PQ -> BT.709 SDR）
        let bt709 = igs.height > 576;
        let pds_map: HashMap<u8, [[u8; 4]; 256]> = igs
            .pds_raw
            .iter()
            .map(|(&pid_k, raw)| {
                let use_pq = opts.hdr_tonemap && bg_is_hdr && pds_looks_like_hdr_pq(raw);
                (pid_k, decode_pds(raw, bt709, use_pq))
            })
            .collect();

        let kind = if is_popup { "popup" } else { "menu" };
        let empty_pal = [[0u8; 4]; 256];

        for pg in pages {
            let pal = pds_map.get(&pg.pal_id).unwrap_or(&empty_pal);
            let mut overlay_canvas =
                RgbaImage::from_pixel(igs.width, igs.height, Rgba([0, 0, 0, 0]));
            let mut has_visible_overlay = false;
            let mut fallback_sel_btn: Option<&IcsBtn> = None;

            for bog in &pg.bogs {
                if bog.btns.is_empty() {
                    continue;
                }
                let chosen = bog
                    .btns
                    .iter()
                    .find(|b| b.id == bog.def_valid)
                    .or_else(|| {
                        if bog.def_valid == 0xFFFF {
                            bog.btns.first()
                        } else {
                            None
                        }
                    });
                let Some(bt) = chosen else { continue };
                if fallback_sel_btn.is_none()
                    && bt.s_obj != 0xFFFF
                    && decoded.contains_key(&bt.s_obj)
                {
                    fallback_sel_btn = Some(bt);
                }
                let oid = if bt.id == pg.def_sel && decoded.contains_key(&bt.s_obj) {
                    bt.s_obj
                } else {
                    bt.n_obj
                };
                if oid == 0xFFFF {
                    continue;
                }
                if let Some((ow, oh, idx_buf)) = decoded.get(&oid) {
                    if *ow > 0 && *oh > 0 {
                        alpha_blend_onto(&mut overlay_canvas, idx_buf, *ow, *oh, pal, bt.x, bt.y);
                        has_visible_overlay = true;
                    }
                }
            }

            // 兼容「背景自带按钮文字、IGS 仅在选中态 (s_obj) 绘制高亮框」的菜单页（如藤本树 17-26 SP）
            if !has_visible_overlay {
                if let Some(bt) = fallback_sel_btn {
                    if let Some((ow, oh, idx_buf)) = decoded.get(&bt.s_obj) {
                        if *ow > 0 && *oh > 0 {
                            alpha_blend_onto(&mut overlay_canvas, idx_buf, *ow, *oh, pal, bt.x, bt.y);
                            has_visible_overlay = true;
                        }
                    }
                }
            }

            // 过滤完全无可见对象（n_obj 与 s_obj 均为 0xFFFF）的纯逻辑初始化占位页
            if !has_visible_overlay {
                continue;
            }

            let final_canvas = match bg_img {
                Some(bg) => {
                    let mut c = bg.clone();
                    imageops::overlay(&mut c, &overlay_canvas, 0, 0);
                    c
                }
                None => overlay_canvas.clone(),
            };

            // 若无背景且开启仅透明，避免重复写两份完全一样的透明 PNG
            let out_path = out_dir.join(format!("{clip_id}_{kind}_page{:02}.png", pg.id));
            final_canvas
                .save(&out_path)
                .map_err(|e| format!("保存 {} 失败: {e}", out_path.display()))?;

            let overlay_path = if opts.export_overlay_only && bg_img.is_some() {
                let ov = out_dir.join(format!("{clip_id}_{kind}_page{:02}_overlay.png", pg.id));
                overlay_canvas
                    .save(&ov)
                    .map_err(|e| format!("保存 {} 失败: {e}", ov.display()))?;
                Some(ov)
            } else {
                None
            };

            // 显式释放避免大批量占用
            drop(final_canvas);
            drop(overlay_canvas);

            results.push(ExportedPage {
                clip_id: clip_id.clone(),
                page_id: pg.id,
                is_popup,
                bg_clip: item.bg_clip.clone(),
                file_path: out_path,
                overlay_path,
            });
        }
    }

    Ok(results)
}

#[allow(dead_code)]
pub fn export_hdmv_menus<F: FnMut(String)>(
    bdmv_dir: &Path,
    out_dir: &Path,
    mut progress: F,
) -> Result<Vec<ExportedPage>, String> {
    export_hdmv_menus_with_opts(
        bdmv_dir,
        out_dir,
        &ExportOptions::default(),
        None,
        |p| progress(p.message),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rle_decoder_handles_single_runs_and_eol() {
        // 3x2: [1, 2, 2] / [0, 3, 3]
        let rle = [
            1, 0, 0x82, 2, 0, 0, // row 0: px 1, 2x px 2, EOL
            0, 0x01, 0, 0x82, 3, 0, 0, // row 1: 1x transparent, 2x px 3, EOL
        ];
        let out = decode_rle(&rle, 3, 2);
        assert_eq!(out, vec![1, 2, 2, 0, 3, 3]);
    }

    #[test]
    fn ycbcr_white_and_black_match_bt709_and_bt601() {
        assert_eq!(ycbcr_to_rgba(16, 128, 128, 255, true), [0, 0, 0, 255]);
        assert_eq!(ycbcr_to_rgba(235, 128, 128, 255, true), [255, 255, 255, 255]);
        assert_eq!(ycbcr_to_rgba(235, 128, 128, 255, false), [255, 255, 255, 255]);
    }
}
