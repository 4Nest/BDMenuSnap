//! 无损 PNG 体积优化引擎（优先调用官方 OptiPNG，缺失时回退内置高压缩无损重编码）：
//! - 官方主页：<https://optipng.sourceforge.net/>
//! - 自动发现顺序：用户自定义路径 -> 程序同级/tools 目录 `optipng` -> 系统 `PATH`
//! - 严格使用 `-out <tmp>` 临时文件原子替换策略，确保原 PNG 在压缩期间随时可安全读取或上传。

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::ImageEncoder;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use std::thread;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 单次 PNG 无损压缩结果。
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PngOptResult {
    pub path: PathBuf,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub engine: &'static str,
}

#[allow(dead_code)]
impl PngOptResult {
    pub fn saved_bytes(&self) -> u64 {
        self.before_bytes.saturating_sub(self.after_bytes)
    }

    pub fn saved_percent(&self) -> f64 {
        if self.before_bytes == 0 || self.after_bytes >= self.before_bytes {
            0.0
        } else {
            (self.before_bytes - self.after_bytes) as f64 * 100.0 / self.before_bytes as f64
        }
    }
}

/// 探测可用 OptiPNG 可执行文件路径（自定义路径 -> 程序目录/tools -> 工作目录/tools -> PATH）。
pub fn find_optipng_binary(custom_path: &str) -> Option<PathBuf> {
    let trimmed = custom_path.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Some(p);
        }
    }

    let bin_name = if cfg!(windows) {
        "optipng.exe"
    } else {
        "optipng"
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [
                dir.join(bin_name),
                dir.join("tools").join(bin_name),
                dir.join("runtime").join(bin_name),
            ] {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        for cand in [cwd.join("tools").join(bin_name), cwd.join(bin_name)] {
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    // 探测系统 PATH
    let mut cmd = Command::new(bin_name);
    cmd.arg("-V")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    if cmd.status().map(|s| s.success()).unwrap_or(false) {
        return Some(PathBuf::from(bin_name));
    }

    None
}

/// 读取检测到的 OptiPNG 版本号（如 `"OptiPNG 7.9.1"`），缓存结果避免设置页每帧拉起子进程。
#[allow(dead_code)]
pub fn detect_optipng_version_cached(custom_path: &str) -> Option<String> {
    if !custom_path.trim().is_empty() {
        return probe_optipng_version(&PathBuf::from(custom_path.trim()));
    }
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| find_optipng_binary("").and_then(|p| probe_optipng_version(&p)))
        .clone()
}

#[allow(dead_code)]
fn probe_optipng_version(bin: &Path) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg("-V")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    if first.is_empty() {
        Some("OptiPNG".to_string())
    } else {
        Some(first.replace("OptiPNG version ", "OptiPNG "))
    }
}

/// 对单个 PNG 文件执行绝对无损压缩（优先官方 OptiPNG，未找到时使用内置高压缩 PNG 重编码兜底）。
pub fn optimize_png_file(
    path: &Path,
    level: u8,
    custom_bin: &str,
) -> Result<PngOptResult, String> {
    if !path.is_file() {
        return Err("PNG 文件不存在".to_string());
    }
    let is_png = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("png"))
        .unwrap_or(false);
    if !is_png {
        return Err("仅支持 PNG 格式".to_string());
    }

    let before_bytes = fs::metadata(path)
        .map_err(|e| format!("读取 PNG 元数据失败: {e}"))?
        .len();
    if before_bytes == 0 {
        return Err("PNG 文件为空".to_string());
    }

    let clamped_level = level.clamp(1, 7);
    let tmp_path = make_temp_png_path(path);

    if let Some(bin) = find_optipng_binary(custom_bin) {
        let _ = fs::remove_file(&tmp_path);
        let mut cmd = Command::new(&bin);
        cmd.arg(format!("-o{clamped_level}"))
            .arg("-strip")
            .arg("all")
            .arg("-quiet")
            .arg("-clobber")
            .arg("-out")
            .arg(&tmp_path)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        match cmd.output() {
            Ok(out) if out.status.success() && tmp_path.is_file() => {
                let after_bytes = replace_if_smaller(path, &tmp_path, before_bytes)?;
                return Ok(PngOptResult {
                    path: path.to_path_buf(),
                    before_bytes,
                    after_bytes,
                    engine: "OptiPNG",
                });
            }
            Ok(out) => {
                let _ = fs::remove_file(&tmp_path);
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(if err.is_empty() {
                    format!("OptiPNG 返回非零状态 ({})", out.status)
                } else {
                    format!("OptiPNG 执行失败: {err}")
                });
            }
            Err(_) => {
                let _ = fs::remove_file(&tmp_path);
            }
        }
    }

    // 兜底：无外部 optipng 时使用纯 Rust 无损最高级 DEFLATE + 自适应滤波重编码
    reencode_png_lossless_fallback(path, &tmp_path)?;
    let after_bytes = replace_if_smaller(path, &tmp_path, before_bytes)?;
    Ok(PngOptResult {
        path: path.to_path_buf(),
        before_bytes,
        after_bytes,
        engine: "内置无损 PNG",
    })
}

fn make_temp_png_path(src: &Path) -> PathBuf {
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("shot");
    let pid = std::process::id();
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;
    src.with_file_name(format!(".{stem}.optipng_{pid}_{nanos:x}.tmp.png"))
}

fn replace_if_smaller(orig: &Path, tmp: &Path, before_bytes: u64) -> Result<u64, String> {
    let new_bytes = fs::metadata(tmp)
        .map_err(|e| format!("读取压缩临时文件失败: {e}"))?
        .len();
    if new_bytes == 0 || new_bytes >= before_bytes {
        let _ = fs::remove_file(tmp);
        return Ok(before_bytes);
    }

    // Windows 下 fs::rename 不能覆盖已存在文件（某些文件系统/占用情况），安全原子替换
    if fs::rename(tmp, orig).is_err() {
        fs::copy(tmp, orig).map_err(|e| {
            let _ = fs::remove_file(tmp);
            format!("写回压缩后的 PNG 失败: {e}")
        })?;
        let _ = fs::remove_file(tmp);
    }
    Ok(new_bytes)
}

fn reencode_png_lossless_fallback(src: &Path, dst: &Path) -> Result<(), String> {
    let img = image::open(src).map_err(|e| format!("解码 PNG 失败: {e}"))?;
    let mut file = fs::File::create(dst).map_err(|e| format!("创建临时 PNG 失败: {e}"))?;
    let encoder = PngEncoder::new_with_quality(
        &mut file,
        CompressionType::Best,
        FilterType::Adaptive,
    );
    match img {
        image::DynamicImage::ImageRgb8(rgb) => encoder
            .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("无损重编码 RGB PNG 失败: {e}")),
        other => {
            let rgba = other.to_rgba8();
            let all_opaque = rgba.pixels().all(|px| px[3] == 255);
            if all_opaque {
                let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
                encoder
                    .write_image(
                        rgb.as_raw(),
                        rgb.width(),
                        rgb.height(),
                        image::ExtendedColorType::Rgb8,
                    )
                    .map_err(|e| format!("无损重编码 RGB PNG 失败: {e}"))
            } else {
                encoder
                    .write_image(
                        rgba.as_raw(),
                        rgba.width(),
                        rgba.height(),
                        image::ExtendedColorType::Rgba8,
                    )
                    .map_err(|e| format!("无损重编码 RGBA PNG 失败: {e}"))
            }
        }
    }
}

/// 后台串行队列工作线程：将新保存的 PNG 按序静默无损压瘦，绝不阻塞截图手感或抢占播放器多核 CPU。
#[allow(dead_code)]
pub struct PngOptWorker {
    tx: Sender<(PathBuf, u8, String)>,
    rx: Receiver<PngOptResult>,
}

#[allow(dead_code)]
impl PngOptWorker {
    pub fn spawn(on_done: impl Fn() + Send + 'static) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<(PathBuf, u8, String)>();
        let (res_tx, res_rx) = mpsc::channel::<PngOptResult>();
        let _ = thread::Builder::new()
            .name("bdmenu-optipng".to_string())
            .spawn(move || {
                while let Ok((path, level, custom_bin)) = job_rx.recv() {
                    if let Ok(res) = optimize_png_file(&path, level, &custom_bin) {
                        if res_tx.send(res).is_err() {
                            break;
                        }
                        on_done();
                    }
                }
            });
        Self {
            tx: job_tx,
            rx: res_rx,
        }
    }

    pub fn enqueue(&self, path: PathBuf, level: u8, custom_bin: String) {
        let _ = self.tx.send((path, level, custom_bin));
    }

    pub fn try_recv(&self) -> Option<PngOptResult> {
        self.rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn lossless_png_optimization_preserves_exact_pixels() {
        let dir = std::env::temp_dir().join(format!(
            "bdmenusnap_pngopt_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("sample.png");

        // 构造带固定渐变与块状色彩的 RGBA 图（alpha 全 255，便于验证无损体积缩减）
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(128, 128, |x, y| {
            Rgba([
                ((x * 2) % 256) as u8,
                ((y * 2) % 256) as u8,
                ((x ^ y) % 256) as u8,
                255,
            ])
        });
        img.save(&p).unwrap();

        let res = optimize_png_file(&p, 1, "").unwrap();
        assert!(res.after_bytes <= res.before_bytes);

        let decoded = image::open(&p).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), img.dimensions());
        assert_eq!(decoded.as_raw(), img.as_raw());

        let _ = fs::remove_dir_all(&dir);
    }
}
