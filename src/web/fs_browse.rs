//! WebUI 服务端目录白名单沙箱与原盘识别浏览。
//! 严格防路径穿越（`..` 与符号链接逃逸），仅允许访问 `--root` 显式授权的目录树。

use crate::config::normalize_path;
use crate::disc::{disc_kind_if_direct_disc, natural_cmp};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct RootEntry {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowseItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    /// 若该目录/文件可直接作为蓝光/DVD/ISO 打开，则给出紧凑徽标（如 `BD · BD-J` / `BD · HDMV` / `DVD` / `ISO`）
    pub disc_badge: Option<String>,
    pub is_uhd: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowseResponse {
    pub current: String,
    pub parent: Option<String>,
    pub roots: Vec<RootEntry>,
    pub items: Vec<BrowseItem>,
}

#[derive(Debug, Clone)]
struct AllowedRoot {
    /// 用于前端展示与传递给 libVLC / BD-J 的友好路径（Windows 保留 `Z:\...` 映射盘符，避免展开为内网 UNC）
    display: PathBuf,
    /// 用于安全边界校验的规范化真实路径（解析符号链接与 `..`）
    canon: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RootSandbox {
    roots: Vec<AllowedRoot>,
}

impl RootSandbox {
    pub fn new(raw_roots: Vec<PathBuf>) -> Self {
        let mut clean: Vec<AllowedRoot> = Vec::new();
        for r in raw_roots {
            if let Ok(canon) = fs::canonicalize(&r) {
                let canon_norm = normalize_path(&canon);
                if canon_norm.is_dir() && !clean.iter().any(|x| x.canon == canon_norm) {
                    let disp = if r.is_absolute() {
                        normalize_path(&r)
                    } else {
                        canon_norm.clone()
                    };
                    clean.push(AllowedRoot {
                        display: disp,
                        canon: canon_norm,
                    });
                }
            }
        }
        if clean.is_empty() {
            if let Ok(cwd) = std::env::current_dir().and_then(fs::canonicalize) {
                let norm = normalize_path(&cwd);
                clean.push(AllowedRoot {
                    display: norm.clone(),
                    canon: norm,
                });
            }
        }
        Self { roots: clean }
    }

    pub fn roots_info(&self) -> Vec<RootEntry> {
        self.roots
            .iter()
            .map(|r| {
                let name = r
                    .display
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| r.display.to_string_lossy().to_string());
                RootEntry {
                    name,
                    path: r.display.to_string_lossy().to_string(),
                }
            })
            .collect()
    }

    /// 校验目标路径（经 `canonicalize` 解析符号链接后）是否严格位于某个授权根目录内，
    /// 并返回保留盘符语义的友好路径（防止 Windows 映射盘符被展开成 UNC）。
    pub fn resolve_allowed(&self, input: &str) -> Result<PathBuf, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return self
                .roots
                .first()
                .map(|r| r.display.clone())
                .ok_or_else(|| "未配置任何可访问根目录".to_string());
        }
        let canon = fs::canonicalize(Path::new(trimmed))
            .map_err(|_| "目标路径不存在或无权限访问".to_string())?;
        let norm_canon = normalize_path(&canon);
        if let Some(root) = self.find_matching_root(&norm_canon) {
            if let Ok(rel) = norm_canon.strip_prefix(&root.canon) {
                if rel.as_os_str().is_empty() {
                    return Ok(root.display.clone());
                }
                return Ok(root.display.join(rel));
            }
            Ok(norm_canon)
        } else {
            Err("拒绝访问：路径超出 --root 授权沙箱范围".to_string())
        }
    }

    fn find_matching_root(&self, norm_canon: &Path) -> Option<&AllowedRoot> {
        #[cfg(windows)]
        {
            let target_low = norm_canon.to_string_lossy().to_ascii_lowercase();
            self.roots.iter().find(|r| {
                let r_low = r.canon.to_string_lossy().to_ascii_lowercase();
                target_low == r_low
                    || target_low.starts_with(&format!("{r_low}\\"))
                    || (r_low.ends_with('\\') && target_low.starts_with(&r_low))
            })
        }
        #[cfg(not(windows))]
        {
            self.roots.iter().find(|r| norm_canon.starts_with(&r.canon))
        }
    }

    fn is_within_roots(&self, candidate: &Path) -> bool {
        let Ok(canon) = fs::canonicalize(candidate) else {
            return false;
        };
        let norm = normalize_path(&canon);
        self.find_matching_root(&norm).is_some()
    }

    pub fn browse(&self, req_path: Option<&str>, query: Option<&str>) -> Result<BrowseResponse, String> {
        let dir = match req_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => self.resolve_allowed(p)?,
            None => self
                .roots
                .first()
                .map(|r| r.display.clone())
                .ok_or_else(|| "未配置任何可访问根目录".to_string())?,
        };
        if !dir.is_dir() {
            return Err("目标不是目录".to_string());
        }

        let parent = dir
            .parent()
            .map(normalize_path)
            .filter(|p| self.is_within_roots(p))
            .map(|p| p.to_string_lossy().to_string());

        let q_low = query
            .map(|q| q.trim().to_ascii_lowercase())
            .filter(|q| !q.is_empty());

        let mut items = Vec::new();
        let rd = fs::read_dir(&dir).map_err(|e| format!("读取目录失败: {e}"))?;
        for entry in rd.flatten() {
            let path = normalize_path(&entry.path());
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "$RECYCLE.BIN" || name == "System Volume Information" {
                continue;
            }
            if let Some(ref ql) = q_low {
                if !name.to_ascii_lowercase().contains(ql) {
                    continue;
                }
            }
            let Ok(meta) = entry.metadata() else { continue };
            let is_dir = meta.is_dir();
            if !is_dir {
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if !matches!(ext.as_str(), "iso" | "m2ts" | "mkv" | "mp4" | "ts" | "vob") {
                    continue;
                }
            }

            let (disc_badge, is_uhd) = if is_dir {
                match disc_kind_if_direct_disc(&path) {
                    Some((badge, uhd)) => (Some(badge), uhd),
                    None => (None, false),
                }
            } else {
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_uppercase();
                let badge = if ext == "ISO" {
                    Some("ISO".to_string())
                } else {
                    Some(ext)
                };
                (badge, false)
            };

            items.push(BrowseItem {
                name,
                path: path.to_string_lossy().to_string(),
                is_dir,
                size_bytes: if is_dir { 0 } else { meta.len() },
                disc_badge,
                is_uhd,
            });
        }

        // 目录在前、按自然序排列
        items.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| natural_cmp(&a.name, &b.name))
        });
        items.truncate(400);

        Ok(BrowseResponse {
            current: dir.to_string_lossy().to_string(),
            parent,
            roots: self.roots_info(),
            items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_blocks_parent_traversal() {
        let tmp = std::env::temp_dir().join(format!("bdms_sb_{}", std::process::id()));
        let sub = tmp.join("allowed");
        let _ = fs::create_dir_all(&sub);
        let sb = RootSandbox::new(vec![sub.clone()]);

        assert!(sb.resolve_allowed(&sub.to_string_lossy()).is_ok());
        assert!(sb.resolve_allowed(&tmp.to_string_lossy()).is_err());
        let escape = sub.join("..");
        assert!(sb.resolve_allowed(&escape.to_string_lossy()).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }
}
