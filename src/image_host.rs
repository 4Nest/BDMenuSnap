//! 跨平台截图一键上传图床引擎（桌面端与 WebUI 共用）：
//! - 原生支持 Pixhost（免 API Key 开箱即用）、ImgBB、PTPImg、Chevereto (v3/v4)、
//!   Lsky Pro 兰空图床及自定义通用 HTTP Multipart 图床；
//! - 基于 `ureq` + `rustls`（零 OpenSSL 系统库依赖），支持配置代理或自动继承系统 `HTTPS_PROXY`/`HTTP_PROXY`；
//! - 支持一键格式化输出 BBCode 缩略图跳转、BBCode 原图、原图直链、Markdown。

use crate::config::{AppConfig, ImageHostProvider, ImageLinkFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::Duration;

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
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(90))
        .timeout_write(Duration::from_secs(90))
        .user_agent("BDMenuSnap/0.3");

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
        ImageHostProvider::Ptpimg => {
            let item = val
                .as_array()
                .and_then(|a| a.first())
                .ok_or_else(|| format!("PTPImg 响应格式异常: {trimmed}"))?;
            let code = item
                .get("code")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("PTPImg 响应缺少 code: {trimmed}"))?;
            let ext = item.get("ext").and_then(|v| v.as_str()).unwrap_or("png");
            Ok((format!("https://ptpimg.me/{code}.{ext}"), None, None))
        }
        ImageHostProvider::Chevereto => {
            let direct = extract_json_path(&val, "image.url")
                .or_else(|| extract_json_path(&val, "image.display_url"))
                .or_else(|| extract_json_path(&val, "data.url"))
                .ok_or_else(|| format!("Chevereto 响应缺少 image.url: {trimmed}"))?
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
        ImageHostProvider::Ptpimg => {
            if cfg.api_key.is_empty() {
                return Err("请先在「设置 → 图床上传」中填写 PTPImg API Key".to_string());
            }
            send_multipart(
                &agent,
                "https://ptpimg.me/upload.php",
                &[
                    ("Accept", "application/json"),
                    ("Referer", "https://ptpimg.me/index.php"),
                ],
                &[("api_key", &cfg.api_key), ("format", "json")],
                "file-upload[0]",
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
    fn ptpimg_and_imgbb_and_custom_json_parsing_works() {
        let ptp = r#"[{"code":"abc123","ext":"png"}]"#;
        let (u, _, _) = parse_provider_response(ImageHostProvider::Ptpimg, "", ptp).unwrap();
        assert_eq!(u, "https://ptpimg.me/abc123.png");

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
}
