//! 跨平台截图一键上传图床引擎（桌面端与 WebUI 共用）：
//! - 原生支持 Pixhost（免 API Key）、Slow.pics（免 API Key，自动关闭 Optimize images 保留无损 PNG）、
//!   PicX (`picx.cx`)、ImgBB、Chevereto (v3/v4)、Lsky Pro 兰空图床及自定义 HTTP Multipart 图床；
//! - 基于 `ureq` + `rustls`（零 OpenSSL 系统库依赖），支持配置代理或自动继承系统 `HTTPS_PROXY`/`HTTP_PROXY`；
//! - 支持一键格式化输出 BBCode 缩略图跳转、BBCode 原图、原图直链、Markdown。

use crate::config::{AppConfig, ImageHostProvider, ImageLinkFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 供上传调用的轻量配置快照（脱离 `AppConfig` 便于跨线程传递）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageHostConfig {
    pub provider: ImageHostProvider,
    pub endpoint: String,
    pub api_key: String,
    pub field_name: String,
    pub custom_header: String,
    pub json_path: String,
    pub proxy: String,
    pub link_format: ImageLinkFormat,
    #[serde(default)]
    pub slowpics_cookie: String,
    #[serde(default)]
    pub slowpics_browser_id: String,
}

impl ImageHostConfig {
    pub fn from_app(cfg: &AppConfig) -> Self {
        Self {
            provider: cfg.image_host_provider,
            endpoint: cfg.image_host_endpoint.trim().to_string(),
            api_key: cfg.image_host_api_key.trim().to_string(),
            field_name: if cfg.image_host_field_name.trim().is_empty() {
                "file".to_string()
            } else {
                cfg.image_host_field_name.trim().to_string()
            },
            custom_header: cfg.image_host_custom_header.trim().to_string(),
            json_path: cfg.image_host_json_path.trim().to_string(),
            proxy: cfg.image_host_proxy.trim().to_string(),
            link_format: cfg.image_host_link_format,
            slowpics_cookie: cfg.slowpics_cookie.trim().to_string(),
            slowpics_browser_id: cfg.slowpics_browser_id.trim().to_string(),
        }
    }
}

/// 单张截图上传结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadedImage {
    pub provider: ImageHostProvider,
    /// 原图直链（或主展示链接）
    pub direct_url: String,
    /// 展示页链接（如 Pixhost `show_url` / ImgBB `url_viewer`）
    pub viewer_url: Option<String>,
    /// 缩略图直链（供 PT 发种 `[url=...][img]...[/img][/url]`）
    pub thumb_url: Option<String>,
    /// 按当前配置已格式化好的最终文本
    pub formatted: String,
}

impl UploadedImage {
    pub fn format_with(&self, fmt: ImageLinkFormat) -> String {
        let link = self
            .viewer_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.direct_url);
        // Slow.pics 返回的是无损画廊页面 (/c/<key>)，不能套进 [img] 否则裂图
        if self.provider == ImageHostProvider::SlowPics {
            return match fmt {
                ImageLinkFormat::DirectUrl => link.to_string(),
                ImageLinkFormat::Bbcode | ImageLinkFormat::BbcodeThumb => {
                    format!("[url={link}]{link}[/url]")
                }
                ImageLinkFormat::Markdown => format!("[Slow.pics]({link})"),
            };
        }
        match fmt {
            ImageLinkFormat::DirectUrl => self.direct_url.clone(),
            ImageLinkFormat::Bbcode => format!("[img]{}[/img]", self.direct_url),
            ImageLinkFormat::BbcodeThumb => {
                if let Some(ref th) = self.thumb_url {
                    if !th.is_empty() {
                        return format!("[url={link}][img]{th}[/img][/url]");
                    }
                }
                format!("[img]{}[/img]", self.direct_url)
            }
            ImageLinkFormat::Markdown => format!("![]({})", self.direct_url),
        }
    }
}

fn build_agent(proxy_raw: &str) -> Result<ureq::Agent, String> {
    build_agent_with_ua(proxy_raw, "BDMenuSnap/0.3")
}

fn build_agent_with_ua(proxy_raw: &str, user_agent: &str) -> Result<ureq::Agent, String> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(90))
        .timeout_write(Duration::from_secs(90))
        .user_agent(user_agent);

    let proxy_str = if !proxy_raw.trim().is_empty() {
        Some(proxy_raw.trim().to_string())
    } else {
        std::env::var("HTTPS_PROXY")
            .or_else(|_| std::env::var("https_proxy"))
            .or_else(|_| std::env::var("HTTP_PROXY"))
            .or_else(|_| std::env::var("http_proxy"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    if let Some(p) = proxy_str {
        let proxy = ureq::Proxy::new(&p).map_err(|e| format!("代理地址无效 ({p}): {e}"))?;
        builder = builder.proxy(proxy);
    }
    Ok(builder.build())
}

/// 构造 RFC 7578 `multipart/form-data` 请求体（零额外 crate 依赖）。
fn build_multipart_body(
    fields: &[(&str, &str)],
    file_field: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
) -> (String, Vec<u8>) {
    let boundary = format!(
        "----BDMenuSnapBoundary{:016x}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64
    );
    let safe_name: String = filename
        .chars()
        .map(|c| match c {
            '"' | '\r' | '\n' | '\\' => '_',
            _ => c,
        })
        .collect();

    let mut body = Vec::with_capacity(file_bytes.len() + 1024);
    for (k, v) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(v.as_bytes());
        body.extend_from_slice(b"\r\n");
    }

    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{file_field}\"; filename=\"{safe_name}\"\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn send_multipart(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    fields: &[(&str, &str)],
    file_field: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
) -> Result<String, String> {
    let (ct_header, body) =
        build_multipart_body(fields, file_field, filename, content_type, file_bytes);
    let mut req = agent.post(url).set("Content-Type", &ct_header);
    for (k, v) in headers {
        if !k.trim().is_empty() {
            req = req.set(k.trim(), v.trim());
        }
    }
    match req.send_bytes(&body) {
        Ok(resp) => resp
            .into_string()
            .map_err(|e| format!("读取图床响应失败: {e}")),
        Err(ureq::Error::Status(code, resp)) => {
            let txt = resp.into_string().unwrap_or_default();
            let brief: String = txt.chars().take(240).collect();
            Err(format!("图床返回 HTTP {code}: {brief}"))
        }
        Err(ureq::Error::Transport(t)) => Err(format!("图床网络连接失败: {t}")),
    }
}

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    }
}

/// 将 Pixhost 缩略图/展示链接推导为标准直链（例：`https://t91.pixhost.to/thumbs/...` -> `https://img91.pixhost.to/images/...`）。
pub fn pixhost_derive_direct_url(th_url: &str, show_url: &str) -> String {
    if let Some(rest) = th_url.strip_prefix("https://t") {
        if let Some(idx) = rest.find(".pixhost.to/thumbs/") {
            let num = &rest[..idx];
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                let tail = &rest[idx + ".pixhost.to/thumbs/".len()..];
                return format!("https://img{num}.pixhost.to/images/{tail}");
            }
        }
    }
    if !show_url.is_empty() {
        show_url.to_string()
    } else {
        th_url.to_string()
    }
}

/// 按点分路径（如 `data.links.url` 或 `0.url`）从 JSON 提取字符串字段。
pub fn extract_json_path<'a>(val: &'a Value, path: &str) -> Option<&'a str> {
    let mut cur = val;
    for seg in path.split('.').map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(idx) = seg.parse::<usize>() {
            cur = cur.get(idx)?;
        } else {
            cur = cur.get(seg)?;
        }
    }
    cur.as_str()
}

/// 递归嗅探 JSON 中的第一个 HTTPS 图片/外链 URL（用于自定义图床留空 JSON 路径时自动兜底）。
pub fn sniff_first_url(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let t = s.trim();
            if t.starts_with("https://") || t.starts_with("http://") {
                Some(t.to_string())
            } else {
                None
            }
        }
        Value::Object(map) => {
            for preferred in ["url", "direct_url", "image_url", "link", "src"] {
                if let Some(v) = map.get(preferred) {
                    if let Some(u) = sniff_first_url(v) {
                        return Some(u);
                    }
                }
            }
            for v in map.values() {
                if let Some(u) = sniff_first_url(v) {
                    return Some(u);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(u) = sniff_first_url(v) {
                    return Some(u);
                }
            }
            None
        }
        _ => None,
    }
}

fn parse_provider_response(
    provider: ImageHostProvider,
    json_path: &str,
    raw: &str,
) -> Result<(String, Option<String>, Option<String>), String> {
    let trimmed = raw.trim();
    if matches!(provider, ImageHostProvider::Custom)
        && (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
    {
        return Ok((trimmed.to_string(), None, None));
    }

    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("图床响应 JSON 解析失败: {e} ({})", &trimmed.chars().take(120).collect::<String>()))?;

    match provider {
        ImageHostProvider::Pixhost => {
            let show = val
                .get("show_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let th = val
                .get("th_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if show.is_empty() && th.is_empty() {
                return Err(format!("Pixhost 未返回图片链接: {trimmed}"));
            }
            let direct = pixhost_derive_direct_url(&th, &show);
            Ok((
                direct,
                (!show.is_empty()).then_some(show),
                (!th.is_empty()).then_some(th),
            ))
        }
        ImageHostProvider::Imgbb => {
            let direct = extract_json_path(&val, "data.url")
                .or_else(|| extract_json_path(&val, "data.display_url"))
                .ok_or_else(|| format!("ImgBB 响应缺少 data.url: {trimmed}"))?
                .to_string();
            let viewer = extract_json_path(&val, "data.url_viewer").map(ToString::to_string);
            let thumb = extract_json_path(&val, "data.medium.url")
                .or_else(|| extract_json_path(&val, "data.thumb.url"))
                .map(ToString::to_string);
            Ok((direct, viewer, thumb))
        }
        ImageHostProvider::SlowPics => {
            let key = val
                .get("key")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("Slow.pics 响应缺少 collection key: {trimmed}"))?;
            let url = format!("https://slow.pics/c/{key}");
            Ok((url.clone(), Some(url), None))
        }
        ImageHostProvider::Picx | ImageHostProvider::Chevereto => {
            let direct = extract_json_path(&val, "image.url")
                .or_else(|| extract_json_path(&val, "image.display_url"))
                .or_else(|| extract_json_path(&val, "data.url"))
                .ok_or_else(|| format!("Chevereto / PicX 响应缺少 image.url: {trimmed}"))?
                .to_string();
            let viewer = extract_json_path(&val, "image.url_viewer").map(ToString::to_string);
            let thumb = extract_json_path(&val, "image.medium.url")
                .or_else(|| extract_json_path(&val, "image.thumb.url"))
                .map(ToString::to_string);
            Ok((direct, viewer, thumb))
        }
        ImageHostProvider::Lsky => {
            let direct = extract_json_path(&val, "data.links.url")
                .or_else(|| extract_json_path(&val, "data.url"))
                .ok_or_else(|| format!("Lsky 响应缺少 data.links.url: {trimmed}"))?
                .to_string();
            let thumb = extract_json_path(&val, "data.links.thumbnail_url")
                .or_else(|| extract_json_path(&val, "data.thumbnail_url"))
                .map(ToString::to_string);
            Ok((direct, None, thumb))
        }
        ImageHostProvider::Custom => {
            let direct = if !json_path.is_empty() {
                extract_json_path(&val, json_path).map(ToString::to_string)
            } else {
                sniff_first_url(&val)
            }
            .ok_or_else(|| format!("未能从响应中提取图片链接（可检查 JSON 路径）: {trimmed}"))?;
            Ok((direct, None, None))
        }
    }
}

/// 将指定本地截图文件上传到已配置的图床。
pub fn upload_image_file(path: &Path, cfg: &ImageHostConfig) -> Result<UploadedImage, String> {
    if cfg.provider == ImageHostProvider::SlowPics {
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("BDMenuSnap");
        return upload_slowpics_collection(&[path.to_path_buf()], title, cfg);
    }
    if !path.is_file() {
        return Err("截图文件不存在或已被移除".to_string());
    }
    let bytes = fs::read(path).map_err(|e| format!("读取截图文件失败: {e}"))?;
    if bytes.is_empty() {
        return Err("截图文件为空".to_string());
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("screenshot.png");
    let mime = guess_mime(path);
    let agent = build_agent(&cfg.proxy)?;

    let raw = match cfg.provider {
        ImageHostProvider::SlowPics => unreachable!(),
        ImageHostProvider::Pixhost => send_multipart(
            &agent,
            "https://api.pixhost.to/images",
            &[("Accept", "application/json")],
            &[("content_type", "0"), ("max_th_size", "420")],
            "img",
            filename,
            mime,
            &bytes,
        )?,
        ImageHostProvider::Picx => {
            if cfg.api_key.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写 PicX (picx.cx) API Key".to_string());
            }
            send_multipart(
                &agent,
                "https://picx.cx/api/1/upload",
                &[("Accept", "application/json"), ("X-API-Key", &cfg.api_key)],
                &[("key", &cfg.api_key), ("format", "json")],
                "source",
                filename,
                mime,
                &bytes,
            )?
        }
        ImageHostProvider::Imgbb => {
            if cfg.api_key.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写 ImgBB API Key".to_string());
            }
            let url = format!(
                "https://api.imgbb.com/1/upload?key={}",
                percent_encoding::utf8_percent_encode(&cfg.api_key, percent_encoding::NON_ALPHANUMERIC)
            );
            send_multipart(
                &agent,
                &url,
                &[("Accept", "application/json")],
                &[],
                "image",
                filename,
                mime,
                &bytes,
            )?
        }
        ImageHostProvider::Chevereto => {
            if cfg.endpoint.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写 Chevereto API 地址".to_string());
            }
            if cfg.api_key.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写 Chevereto API Key".to_string());
            }
            send_multipart(
                &agent,
                &cfg.endpoint,
                &[("Accept", "application/json"), ("X-API-Key", &cfg.api_key)],
                &[("key", &cfg.api_key), ("format", "json")],
                "source",
                filename,
                mime,
                &bytes,
            )?
        }
        ImageHostProvider::Lsky => {
            if cfg.endpoint.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写 Lsky Pro API 地址".to_string());
            }
            let mut headers: Vec<(&str, String)> = vec![("Accept", "application/json".to_string())];
            if !cfg.api_key.is_empty() {
                let auth = if cfg.api_key.to_ascii_lowercase().starts_with("bearer ") {
                    cfg.api_key.clone()
                } else {
                    format!("Bearer {}", cfg.api_key)
                };
                headers.push(("Authorization", auth));
            }
            let hdr_refs: Vec<(&str, &str)> =
                headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
            send_multipart(
                &agent,
                &cfg.endpoint,
                &hdr_refs,
                &[],
                "file",
                filename,
                mime,
                &bytes,
            )?
        }
        ImageHostProvider::Custom => {
            if cfg.endpoint.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写自定义图床接口 URL".to_string());
            }
            let mut headers: Vec<(String, String)> =
                vec![("Accept".to_string(), "application/json".to_string())];
            if !cfg.custom_header.is_empty() {
                if let Some((k, v)) = cfg.custom_header.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            if !cfg.api_key.is_empty()
                && !headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("x-api-key"))
            {
                headers.push(("X-API-Key".to_string(), cfg.api_key.clone()));
            }
            let hdr_refs: Vec<(&str, &str)> = headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            send_multipart(
                &agent,
                &cfg.endpoint,
                &hdr_refs,
                &[],
                &cfg.field_name,
                filename,
                mime,
                &bytes,
            )?
        }
    };

    let (direct_url, viewer_url, thumb_url) =
        parse_provider_response(cfg.provider, &cfg.json_path, &raw)?;
    let mut res = UploadedImage {
        provider: cfg.provider,
        direct_url,
        viewer_url,
        thumb_url,
        formatted: String::new(),
    };
    res.formatted = res.format_with(cfg.link_format);
    Ok(res)
}

#[derive(Clone)]
struct SlowPicsSession {
    auth_fingerprint: String,
    xsrf_token: String,
    cookie_header: String,
    browser_id: String,
    logged_in: bool,
    fetched_at: Instant,
}

fn slowpics_session_cache() -> &'static Mutex<Option<SlowPicsSession>> {
    static CACHE: OnceLock<Mutex<Option<SlowPicsSession>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

const SLOWPICS_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// 解析用户填入的 Slow.pics 登录 Cookie（支持整条 `Cookie:` 头、`SLW_SESSION=...; remember-me=...` 或裸值）。
/// 返回 `(过滤 XSRF-TOKEN 后的有序键值对, 若内含 BROWSER-ID 则提取返回)`。
pub fn parse_slowpics_auth_cookies(raw: &str) -> (Vec<(String, String)>, Option<String>) {
    let trimmed = raw
        .trim()
        .trim_start_matches("Cookie:")
        .trim_start_matches("cookie:")
        .trim();
    if trimmed.is_empty() {
        return (Vec::new(), None);
    }
    if !trimmed.contains('=') {
        // 仅粘贴了裸的 SLW_SESSION / JSESSIONID 值
        return (vec![("SLW_SESSION".to_string(), trimmed.to_string())], None);
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut extracted_bid: Option<String> = None;
    for part in trimmed.split(';') {
        let seg = part.trim();
        let Some((k_raw, v_raw)) = seg.split_once('=') else {
            continue;
        };
        let k = k_raw.trim();
        let v = v_raw.trim();
        if k.is_empty() || v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case("XSRF-TOKEN") {
            // 始终采用本次 GET /collection 下发的最新 XSRF-TOKEN
            continue;
        }
        if k.eq_ignore_ascii_case("BROWSER-ID") {
            extracted_bid = Some(v.to_string());
            continue;
        }
        if let Some(existing) = pairs.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(k)) {
            existing.1 = v.to_string();
        } else {
            pairs.push((k.to_string(), v.to_string()));
        }
    }
    (pairs, extracted_bid)
}

/// 生成可用于 Slow.pics 找回与管理上传记录的持久化 UUID v4 `BROWSER-ID`。
#[allow(dead_code)]
pub fn generate_slowpics_browser_id() -> String {
    random_uuid_v4()
}

/// 清除已缓存的 Slow.pics 会话（在修改 Cookie 后调用）。
pub fn invalidate_slowpics_session() {
    if let Ok(mut guard) = slowpics_session_cache().lock() {
        *guard = None;
    }
}

/// 校验 Slow.pics 登录态（返回 `Ok(true)` 表示已登录个人账号、`Ok(false)` 表示匿名会话）。
pub fn verify_slowpics_login(cfg: &ImageHostConfig) -> Result<bool, String> {
    let agent = build_agent_with_ua(&cfg.proxy, SLOWPICS_UA)?;
    let sess = fetch_slowpics_session(&agent, cfg, true)?;
    Ok(sess.logged_in)
}

fn fetch_slowpics_session(
    agent: &ureq::Agent,
    cfg: &ImageHostConfig,
    force_refresh: bool,
) -> Result<SlowPicsSession, String> {
    let auth_fp = format!("{}|{}", cfg.slowpics_cookie.trim(), cfg.slowpics_browser_id.trim());
    if !force_refresh {
        if let Ok(guard) = slowpics_session_cache().lock() {
            if let Some(ref sess) = *guard {
                // Slow.pics 下发的 XSRF-TOKEN 有效期为 14 天，进程内复用 60 分钟大幅降低 /collection 频控风险
                if sess.auth_fingerprint == auth_fp
                    && sess.fetched_at.elapsed() < Duration::from_secs(3600)
                {
                    return Ok(sess.clone());
                }
            }
        }
    }

    let (mut cookie_pairs, cookie_bid) = parse_slowpics_auth_cookies(&cfg.slowpics_cookie);
    let has_user_auth = !cookie_pairs.is_empty();
    let browser_id = if !cfg.slowpics_browser_id.trim().is_empty() {
        cfg.slowpics_browser_id.trim().to_string()
    } else if let Some(bid) = cookie_bid {
        bid
    } else {
        random_uuid_v4()
    };

    let mut req = agent
        .get("https://slow.pics/collection")
        .set("User-Agent", SLOWPICS_UA)
        .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .set("Accept-Language", "en-US,en;q=0.9");

    if has_user_auth {
        let mut init_cookies: Vec<String> = cookie_pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        init_cookies.push(format!("BROWSER-ID={browser_id}"));
        req = req.set("Cookie", &init_cookies.join("; "));
    }

    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(429, resp) => {
            let retry = resp.header("retry-after").unwrap_or("").to_string();
            if !retry.is_empty() {
                format!("Slow.pics 会话请求受限 (HTTP 429，请等待约 {retry} 秒后重试)")
            } else {
                "Slow.pics 会话请求过于频繁 (HTTP 429)，请稍等片刻后重试".to_string()
            }
        }
        ureq::Error::Status(code, _) => format!("连接 Slow.pics 失败 (HTTP {code})"),
        ureq::Error::Transport(t) => format!("连接 Slow.pics 网络错误: {t}"),
    })?;

    let mut xsrf = String::new();
    for raw_cookie in resp.all("set-cookie") {
        if let Some(kv) = raw_cookie.split(';').next().map(str::trim) {
            if let Some((k, v)) = kv.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if k.is_empty() || v.is_empty() {
                    continue;
                }
                if k.eq_ignore_ascii_case("XSRF-TOKEN") {
                    xsrf = v.to_string();
                }
                if let Some(existing) = cookie_pairs.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(k)) {
                    existing.1 = v.to_string();
                } else {
                    cookie_pairs.push((k.to_string(), v.to_string()));
                }
            }
        }
    }
    let html = resp.into_string().unwrap_or_default();

    if xsrf.is_empty() {
        return Err("未能从 Slow.pics 获取 XSRF-TOKEN 会话凭证".to_string());
    }

    let logged_in = html.contains("var login = true")
        || html.contains("var login=true")
        || html.contains("/account/collections");
    if has_user_auth && !logged_in {
        return Err(
            "Slow.pics 登录 Cookie 已过期或无效（未识别为登录态），请在浏览器重新登录 slow.pics 并复制最新 Cookie"
                .to_string(),
        );
    }

    if let Some(existing) = cookie_pairs
        .iter_mut()
        .find(|(ek, _)| ek.eq_ignore_ascii_case("BROWSER-ID"))
    {
        existing.1 = browser_id.clone();
    } else {
        cookie_pairs.push(("BROWSER-ID".to_string(), browser_id.clone()));
    }

    let cookie_header = cookie_pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");

    let sess = SlowPicsSession {
        auth_fingerprint: auth_fp,
        xsrf_token: xsrf,
        cookie_header,
        browser_id,
        logged_in,
        fetched_at: Instant::now(),
    };

    if let Ok(mut guard) = slowpics_session_cache().lock() {
        *guard = Some(sess.clone());
    }
    Ok(sess)
}

fn build_text_multipart_body(fields: &[(String, String)]) -> (String, Vec<u8>) {
    let boundary = format!(
        "----BDMenuSnapSlowPics{:016x}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64
    );
    let mut body = Vec::with_capacity(1024);
    for (k, v) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(v.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// 解析 Slow.pics `/upload/collection` 返回的 `(collectionUuid, key, imageUuids)`。
fn parse_slowpics_collection_init(raw: &str) -> Result<(String, String, Vec<String>), String> {
    let val: Value = serde_json::from_str(raw.trim())
        .map_err(|e| format!("Slow.pics 创建合集响应解析失败: {e}"))?;
    let col_uuid = val
        .get("collectionUuid")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Slow.pics 响应缺少 collectionUuid: {raw}"))?
        .to_string();
    let key = val
        .get("key")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Slow.pics 响应缺少 key: {raw}"))?
        .to_string();

    let mut image_uuids = Vec::new();
    if let Some(arr) = val.get("images").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                image_uuids.push(s.to_string());
            } else if let Some(inner) = item.as_array() {
                for s in inner.iter().filter_map(|v| v.as_str()) {
                    image_uuids.push(s.to_string());
                }
            }
        }
    }
    if image_uuids.is_empty() {
        return Err(format!("Slow.pics 未分配图片 UUID: {raw}"));
    }
    Ok((col_uuid, key, image_uuids))
}

/// 将单张或多张本地截图打包上传为一个无损 Slow.pics 合集（自动关闭 `Optimize images` 保留原画 PNG）。
pub fn upload_slowpics_collection(
    paths: &[PathBuf],
    collection_name: &str,
    cfg: &ImageHostConfig,
) -> Result<UploadedImage, String> {
    if paths.is_empty() {
        return Err("没有可上传的截图".to_string());
    }

    struct PreparedImg {
        filename: String,
        stem: String,
        mime: &'static str,
        bytes: Vec<u8>,
        sha256: String,
    }

    let mut prepared = Vec::with_capacity(paths.len());
    for p in paths {
        if !p.is_file() {
            return Err(format!("截图文件不存在: {}", p.display()));
        }
        let bytes = fs::read(p).map_err(|e| format!("读取截图文件失败: {e}"))?;
        if bytes.is_empty() {
            return Err(format!("截图文件为空: {}", p.display()));
        }
        let filename = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("screenshot.png")
            .to_string();
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("screenshot")
            .to_string();
        let sha256 = sha256_hex(&bytes);
        prepared.push(PreparedImg {
            filename,
            stem,
            mime: guess_mime(p),
            bytes,
            sha256,
        });
    }

    let agent = build_agent_with_ua(&cfg.proxy, SLOWPICS_UA)?;
    let title_raw = if collection_name.trim().is_empty() {
        "BDMenuSnap"
    } else {
        collection_name.trim()
    };
    let title: String = title_raw.chars().take(100).collect();

    // 若缓存会话失效遇 403，自动刷新一次 XSRF 会话重试
    let mut last_err = String::new();
    let mut sess_opt = None;
    let mut init_raw = String::new();

    for attempt in 0..2 {
        let sess = fetch_slowpics_session(&agent, cfg, attempt > 0)?;
        let mut fields: Vec<(String, String)> = vec![
            ("collectionName".into(), title.clone()),
            ("browserId".into(), sess.browser_id.clone()),
            // 严格关闭 Optimize images，确保原画无损 PNG 直存
            ("optimizeImages".into(), "false".into()),
            ("stripHdr".into(), "false".into()),
            ("desiredFileType".into(), "image/png".into()),
            ("hentai".into(), "false".into()),
            ("public".into(), "false".into()),
            ("removeAfter".into(), String::new()),
        ];
        for (i, item) in prepared.iter().enumerate() {
            let safe_stem: String = item.stem.chars().take(80).collect();
            fields.push((format!("images[{i}].name"), safe_stem));
            fields.push((format!("images[{i}].hentai"), "false".into()));
            fields.push((format!("images[{i}].hashSum"), item.sha256.clone()));
            fields.push((format!("images[{i}].sortOrder"), i.to_string()));
        }

        let (ct, body) = build_text_multipart_body(&fields);
        let req = agent
            .post("https://slow.pics/upload/collection")
            .set("User-Agent", SLOWPICS_UA)
            .set("Accept", "*/*")
            .set("Accept-Language", "en-US,en;q=0.9")
            .set("Content-Type", &ct)
            .set("Cookie", &sess.cookie_header)
            .set("X-XSRF-TOKEN", &sess.xsrf_token)
            .set("Origin", "https://slow.pics")
            .set("Referer", "https://slow.pics/collection")
            .set("Sec-Fetch-Site", "same-origin")
            .set("Sec-Fetch-Mode", "cors")
            .set("Sec-Fetch-Dest", "empty");

        match req.send_bytes(&body) {
            Ok(resp) => {
                init_raw = resp
                    .into_string()
                    .map_err(|e| format!("读取 Slow.pics 响应失败: {e}"))?;
                sess_opt = Some(sess);
                break;
            }
            Err(ureq::Error::Status(403, _)) if attempt == 0 => {
                if let Ok(mut guard) = slowpics_session_cache().lock() {
                    *guard = None;
                }
                last_err = "Slow.pics 会话失效 (HTTP 403)".to_string();
                continue;
            }
            Err(ureq::Error::Status(429, resp)) => {
                let txt = resp.into_string().unwrap_or_default();
                if txt.contains("LIMIT_INCOMPLETE_UPLOAD") {
                    return Err("Slow.pics 检测到上一笔未完成的上传，请等待约 5 分钟后重试".to_string());
                }
                let brief: String = txt.chars().take(160).collect();
                return Err(if brief.is_empty() {
                    "Slow.pics 创建合集受限 (HTTP 429)，请稍等片刻后重试".to_string()
                } else {
                    format!("Slow.pics 创建合集受限 (HTTP 429): {brief}")
                });
            }
            Err(ureq::Error::Status(code, resp)) => {
                let txt = resp.into_string().unwrap_or_default();
                let brief: String = txt.chars().take(200).collect();
                return Err(format!("Slow.pics 创建合集失败 (HTTP {code}): {brief}"));
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(format!("Slow.pics 网络连接失败: {t}"));
            }
        }
    }

    let Some(sess) = sess_opt else {
        return Err(if last_err.is_empty() {
            "Slow.pics 创建合集失败".to_string()
        } else {
            last_err
        });
    };

    let (col_uuid, col_key, img_uuids) = parse_slowpics_collection_init(&init_raw)?;
    if img_uuids.len() < prepared.len() {
        return Err(format!(
            "Slow.pics 返回图片槽位数不足 ({} < {})",
            img_uuids.len(),
            prepared.len()
        ));
    }

    let referer = format!("https://slow.pics/c/{col_key}/edit");
    for (item, img_uuid) in prepared.iter().zip(img_uuids.iter()) {
        let url = format!("https://slow.pics/upload/image/{img_uuid}");
        let headers = [
            ("User-Agent", SLOWPICS_UA),
            ("Accept", "*/*"),
            ("Accept-Language", "en-US,en;q=0.9"),
            ("Cookie", sess.cookie_header.as_str()),
            ("X-XSRF-TOKEN", sess.xsrf_token.as_str()),
            ("Origin", "https://slow.pics"),
            ("Referer", referer.as_str()),
            ("Sec-Fetch-Site", "same-origin"),
            ("Sec-Fetch-Mode", "cors"),
            ("Sec-Fetch-Dest", "empty"),
        ];
        let fields = [
            ("collectionUuid", col_uuid.as_str()),
            ("imageUuid", img_uuid.as_str()),
            ("browserId", sess.browser_id.as_str()),
            ("originalName", item.filename.as_str()),
        ];
        send_multipart(
            &agent,
            &url,
            &headers,
            &fields,
            "file",
            &item.filename,
            item.mime,
            &item.bytes,
        )?;
    }

    let page_url = format!("https://slow.pics/c/{col_key}");
    let mut res = UploadedImage {
        provider: ImageHostProvider::SlowPics,
        direct_url: page_url.clone(),
        viewer_url: Some(page_url),
        thumb_url: None,
        formatted: String::new(),
    };
    res.formatted = res.format_with(cfg.link_format);
    Ok(res)
}

/// 零依赖纯标准库 RFC 6234 SHA-256（小写 64 位十六进制），供 Slow.pics `hashSum` 使用。
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

/// 生成标准格式 UUID v4（无需额外依赖）。
fn random_uuid_v4() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let mut bytes = [0u8; 16];
    let s1 = RandomState::new().build_hasher().finish();
    let s2 = RandomState::new().build_hasher().finish()
        ^ (chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64);
    bytes[..8].copy_from_slice(&s1.to_le_bytes());
    bytes[8..].copy_from_slice(&s2.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixhost_response_derives_direct_and_formats_bbcode() {
        let raw = r#"{"name":"shot.png","show_url":"https://pixhost.to/show/123/456_shot.png","th_url":"https://t91.pixhost.to/thumbs/123/456_shot.png"}"#;
        let (direct, viewer, thumb) =
            parse_provider_response(ImageHostProvider::Pixhost, "", raw).unwrap();
        assert_eq!(direct, "https://img91.pixhost.to/images/123/456_shot.png");
        assert_eq!(
            viewer.as_deref(),
            Some("https://pixhost.to/show/123/456_shot.png")
        );
        assert_eq!(
            thumb.as_deref(),
            Some("https://t91.pixhost.to/thumbs/123/456_shot.png")
        );

        let img = UploadedImage {
            provider: ImageHostProvider::Pixhost,
            direct_url: direct,
            viewer_url: viewer,
            thumb_url: thumb,
            formatted: String::new(),
        };
        assert_eq!(
            img.format_with(ImageLinkFormat::BbcodeThumb),
            "[url=https://pixhost.to/show/123/456_shot.png][img]https://t91.pixhost.to/thumbs/123/456_shot.png[/img][/url]"
        );
        assert_eq!(
            img.format_with(ImageLinkFormat::Bbcode),
            "[img]https://img91.pixhost.to/images/123/456_shot.png[/img]"
        );
    }

    #[test]
    fn picx_slowpics_imgbb_and_custom_json_parsing_works() {
        let picx = r#"{"status_code":200,"image":{"url":"https://picx.cx/images/abc.png","url_viewer":"https://picx.cx/image/abc","medium":{"url":"https://picx.cx/images/abc.md.png"}}}"#;
        let (u, v, t) = parse_provider_response(ImageHostProvider::Picx, "", picx).unwrap();
        assert_eq!(u, "https://picx.cx/images/abc.png");
        assert_eq!(v.as_deref(), Some("https://picx.cx/image/abc"));
        assert_eq!(t.as_deref(), Some("https://picx.cx/images/abc.md.png"));

        let slow_init = r#"{"collectionUuid":"16f904e5-ea12-41fb-817f-78f7a3fe9bc9","images":[["d9147ecd-cd4b-4c9a-9935-b9a98755010c","aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"]],"key":"g0AdOKvR"}"#;
        let (cid, key, uuids) = parse_slowpics_collection_init(slow_init).unwrap();
        assert_eq!(cid, "16f904e5-ea12-41fb-817f-78f7a3fe9bc9");
        assert_eq!(key, "g0AdOKvR");
        assert_eq!(uuids.len(), 2);

        let slow_img = UploadedImage {
            provider: ImageHostProvider::SlowPics,
            direct_url: "https://slow.pics/c/g0AdOKvR".to_string(),
            viewer_url: Some("https://slow.pics/c/g0AdOKvR".to_string()),
            thumb_url: None,
            formatted: String::new(),
        };
        assert_eq!(
            slow_img.format_with(ImageLinkFormat::BbcodeThumb),
            "[url=https://slow.pics/c/g0AdOKvR]https://slow.pics/c/g0AdOKvR[/url]"
        );
        assert_eq!(
            slow_img.format_with(ImageLinkFormat::Markdown),
            "[Slow.pics](https://slow.pics/c/g0AdOKvR)"
        );

        let imgbb = r#"{"data":{"url":"https://i.ibb.co/x/shot.png","url_viewer":"https://ibb.co/x","thumb":{"url":"https://i.ibb.co/x/th.png"}}}"#;
        let (u2, v2, t2) = parse_provider_response(ImageHostProvider::Imgbb, "", imgbb).unwrap();
        assert_eq!(u2, "https://i.ibb.co/x/shot.png");
        assert_eq!(v2.as_deref(), Some("https://ibb.co/x"));
        assert_eq!(t2.as_deref(), Some("https://i.ibb.co/x/th.png"));

        let custom = r#"{"ok":true,"payload":{"file":{"link":"https://cdn.example.com/a.png"}}}"#;
        let (u3, _, _) =
            parse_provider_response(ImageHostProvider::Custom, "payload.file.link", custom)
                .unwrap();
        assert_eq!(u3, "https://cdn.example.com/a.png");

        let (u4, _, _) = parse_provider_response(ImageHostProvider::Custom, "", custom).unwrap();
        assert_eq!(u4, "https://cdn.example.com/a.png");
    }

    #[test]
    fn sha256_matches_nist_vectors_and_legacy_ptpimg_falls_back() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 老配置里残留 "Ptpimg" 时平滑回退到 Pixhost
        let p: ImageHostProvider = serde_json::from_str("\"Ptpimg\"").unwrap();
        assert_eq!(p, ImageHostProvider::Pixhost);

        // Slow.pics Cookie 解析：剥离旧 XSRF-TOKEN、提取 BROWSER-ID、兼容 Cookie: 前缀
        let (pairs, bid) = parse_slowpics_auth_cookies(
            "Cookie: SLW_SESSION=sess123; XSRF-TOKEN=old; BROWSER-ID=bid-999; remember-me=rm456",
        );
        assert_eq!(bid.as_deref(), Some("bid-999"));
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0], ("SLW_SESSION".to_string(), "sess123".to_string()));
        assert_eq!(pairs[1], ("remember-me".to_string(), "rm456".to_string()));
    }

    #[test]
    #[ignore]
    fn live_slowpics_upload_smoke() {
        use image::{ImageBuffer, Rgba};
        let dir = std::env::temp_dir().join(format!("bdms_slowpics_live_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("Spider-Man_2026_中文测试_01.png");
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_fn(16, 16, |x, y| Rgba([(x * 16) as u8, (y * 16) as u8, 128, 255]));
        img.save(&p).unwrap();

        let cfg = ImageHostConfig {
            provider: ImageHostProvider::SlowPics,
            endpoint: String::new(),
            api_key: String::new(),
            field_name: "file".to_string(),
            custom_header: String::new(),
            json_path: String::new(),
            proxy: String::new(),
            link_format: ImageLinkFormat::BbcodeThumb,
            slowpics_cookie: String::new(),
            slowpics_browser_id: String::new(),
        };
        let res = upload_image_file(&p, &cfg);
        let _ = fs::remove_dir_all(&dir);
        match res {
            Ok(u) => {
                println!("SLOWPICS_LIVE_OK: direct={} formatted={}", u.direct_url, u.formatted);
                assert!(u.direct_url.starts_with("https://slow.pics/c/"));
            }
            Err(e) => panic!("SLOWPICS_LIVE_ERR: {e}"),
        }
    }
}
