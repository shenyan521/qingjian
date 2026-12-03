use crate::library::AppLibrary;
use crate::system_open::open_in_os;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use url::Url;

const READER_HOST_JS: &str = include_str!("../../reader-dist/reader-host.js");
const READER_JS: &[u8] = include_bytes!("../../reader-dist/reader.js");
const READER_CSS: &[u8] = include_bytes!("../../reader-dist/reader.css");

pub fn start(lib: Arc<AppLibrary>, token: String) -> Result<String, String> {
    let server = Server::http("127.0.0.1:0").map_err(|e| format!("无法启动内置本地服务: {e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .ok_or_else(|| "无法获取本地服务端口".to_string())?;

    let token_arc = Arc::new(token.clone());
    let server = Arc::new(server);

    // 4 个轻量并发工作线程处理本地 WebView 请求
    for idx in 0..4 {
        let srv = Arc::clone(&server);
        let lib = Arc::clone(&lib);
        let tok = Arc::clone(&token_arc);
        std::thread::Builder::new()
            .name(format!("qingjian-http-{idx}"))
            .spawn(move || {
                while let Ok(req) = srv.recv() {
                    handle_request(req, &lib, &tok, port);
                }
            })
            .map_err(|e| format!("无法启动 HTTP 线程: {e}"))?;
    }

    Ok(format!("http://127.0.0.1:{port}?token={token}"))
}

fn handle_request(mut req: Request, lib: &AppLibrary, token: &str, port: u16) {
    let origin = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Origin"))
        .map(|h| h.value.as_str().to_string())
        .unwrap_or_default();

    if *req.method() == Method::Options {
        let resp = with_cors(Response::empty(StatusCode(204)), &origin, port);
        let _ = req.respond(resp);
        return;
    }

    let raw_url = format!("http://127.0.0.1{}", req.url());
    let parsed = match Url::parse(&raw_url) {
        Ok(u) => u,
        Err(_) => {
            respond_json(req, 400, json!({ "error": "无效请求路径" }), &origin, port);
            return;
        }
    };
    let path = parsed.path().to_string();
    let query: HashMap<String, String> = parsed.query_pairs().into_owned().collect();

    // 校验会话令牌
    let header_tok = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("X-Session"))
        .map(|h| h.value.as_str())
        .unwrap_or("");
    let query_tok = query.get("token").map(String::as_str).unwrap_or("");
    let provided = if !header_tok.is_empty() {
        header_tok
    } else {
        query_tok
    };
    if provided != token {
        respond_json(
            req,
            403,
            json!({ "error": "会话已失效，请重新打开应用" }),
            &origin,
            port,
        );
        return;
    }

    match *req.method() {
        Method::Get => handle_get(req, lib, &path, &query, token, &origin, port),
        Method::Post => {
            let mut body_bytes = Vec::new();
            if let Err(e) = req
                .as_reader()
                .take(10 * 1024 * 1024 + 1)
                .read_to_end(&mut body_bytes)
            {
                respond_json(
                    req,
                    400,
                    json!({ "error": format!("读取请求失败: {e}") }),
                    &origin,
                    port,
                );
                return;
            }
            if body_bytes.len() > 10 * 1024 * 1024 {
                respond_json(
                    req,
                    400,
                    json!({ "error": "数据超过 10 MiB 上限" }),
                    &origin,
                    port,
                );
                return;
            }
            let body: Value = if body_bytes.is_empty() {
                json!({})
            } else {
                match serde_json::from_slice(&body_bytes) {
                    Ok(v) => v,
                    Err(e) => {
                        respond_json(
                            req,
                            400,
                            json!({ "error": format!("JSON 格式无效: {e}") }),
                            &origin,
                            port,
                        );
                        return;
                    }
                }
            };
            handle_post(req, lib, &path, &body, &origin, port);
        }
        _ => respond_json(
            req,
            405,
            json!({ "error": "不支持的请求方法" }),
            &origin,
            port,
        ),
    }
}

fn handle_get(
    req: Request,
    lib: &AppLibrary,
    path: &str,
    query: &HashMap<String, String>,
    token: &str,
    origin: &str,
    port: u16,
) {
    match path {
        "/api/health" => respond_json(
            req,
            200,
            json!({ "ok": true, "name": "青简", "version": env!("CARGO_PKG_VERSION"), "engine": "rust" }),
            origin,
            port,
        ),
        "/api/stat" => respond_json(req, 200, lib.stats(), origin, port),
        "/api/library" => respond_json(req, 200, lib.summary(), origin, port),
        "/api/library/progress" => respond_json(req, 200, lib.progress_status(), origin, port),
        "/api/semantic/status" => respond_json(req, 200, lib.semantic_status(), origin, port),
        "/api/settings" => respond_json(req, 200, lib.get_settings(), origin, port),
        "/api/marks" => respond_json(req, 200, lib.get_marks(), origin, port),
        "/api/history" => respond_json(req, 200, lib.history(), origin, port),
        "/api/tags" => respond_json(req, 200, lib.tags_summary(), origin, port),
        "/api/presets" => respond_json(
            req,
            200,
            crate::metadata::builtin_presets_json(),
            origin,
            port,
        ),
        "/api/conflicts" => respond_json(
            req,
            200,
            crate::metadata::builtin_conflicts_json(),
            origin,
            port,
        ),
        "/api/book" => {
            let bid = query.get("bid").map(String::as_str).unwrap_or("");
            match lib.book_detail(bid) {
                Some(v) => respond_json(req, 200, v, origin, port),
                None => respond_json(req, 404, json!({ "error": "未找到该书籍" }), origin, port),
            }
        }
        "/api/file" => {
            let fid = query.get("fid").and_then(|s| s.parse::<u32>().ok());
            match fid.and_then(|id| lib.file_info(id)) {
                Some(v) => respond_json(req, 200, v, origin, port),
                None => respond_json(req, 404, json!({ "error": "未找到文件记录" }), origin, port),
            }
        }
        "/api/progress" => {
            let bid = query.get("bid").map(String::as_str).unwrap_or("");
            respond_json(req, 200, lib.get_progress(bid), origin, port);
        }
        "/api/random" => {
            let n = query
                .get("n")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(5);
            let cls: Vec<String> = query
                .get("cls")
                .map(|s| {
                    s.split(',')
                        .filter(|x| !x.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let h = query.get("h").map(String::as_str).unwrap_or("");
            let wc = query.get("wc").map(String::as_str).unwrap_or("");
            respond_json(req, 200, lib.random_books(n, &cls, h, wc), origin, port);
        }
        "/api/reader" => {
            let Some(fid) = query.get("fid").and_then(|s| s.parse::<u32>().ok()) else {
                respond_json(req, 400, json!({ "error": "缺少文件编号" }), origin, port);
                return;
            };
            let enc = query.get("encoding").map(String::as_str);
            match lib.read_for_reader(fid, enc) {
                Ok(book) => {
                    let row = lib
                        .file_info(fid)
                        .unwrap_or_else(|| json!({ "bid": format!("b{fid}") }));
                    let bid = row
                        .get("bid")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let sections: Vec<Value> = book
                        .sections
                        .iter()
                        .map(|s| json!({ "title": s.title, "chars": s.text.chars().count() }))
                        .collect();
                    respond_json(
                        req,
                        200,
                        json!({
                            "fid": fid,
                            "bid": bid,
                            "kind": book.kind,
                            "title": book.title,
                            "sections": sections,
                            "progress": lib.progress_for_file(&bid, fid),
                        }),
                        origin,
                        port,
                    );
                }
                Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
            }
        }
        "/api/reader-search" => {
            let Some(fid) = query.get("fid").and_then(|s| s.parse::<u32>().ok()) else {
                respond_json(req, 400, json!({"error": "缺少文件编号"}), origin, port);
                return;
            };
            let text = query.get("q").map(String::as_str).unwrap_or("");
            let offset = query
                .get("offset")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let limit = query
                .get("limit")
                .and_then(|s| s.parse().ok())
                .unwrap_or(50);
            match lib.search_reader(
                fid,
                text,
                offset,
                limit,
                query.get("encoding").map(String::as_str),
            ) {
                Ok(value) => respond_json(req, 200, value, origin, port),
                Err(error) => respond_json(req, 400, json!({"error": error}), origin, port),
            }
        }
        "/assets/reader.js" => respond_bytes(
            req,
            200,
            READER_JS.to_vec(),
            "application/javascript; charset=utf-8",
            origin,
            port,
        ),
        "/assets/reader.css" => respond_bytes(
            req,
            200,
            READER_CSS.to_vec(),
            "text/css; charset=utf-8",
            origin,
            port,
        ),
        "/assets/reader-host.js" => respond_bytes(
            req,
            200,
            READER_HOST_JS.as_bytes().to_vec(),
            "application/javascript; charset=utf-8",
            origin,
            port,
        ),
        _ if path.starts_with("/reader/") => {
            handle_reader_route(req, lib, path, query, token, origin, port);
        }
        _ => respond_json(req, 404, json!({ "error": "接口不存在" }), origin, port),
    }
}

fn handle_reader_route(
    req: Request,
    lib: &AppLibrary,
    path: &str,
    query: &HashMap<String, String>,
    token: &str,
    origin: &str,
    port: u16,
) {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 4 {
        respond_json(req, 400, json!({ "error": "无效阅读路径" }), origin, port);
        return;
    }
    let Ok(fid) = parts[2].parse::<u32>() else {
        respond_json(req, 400, json!({ "error": "无效文件编号" }), origin, port);
        return;
    };
    let kind = parts[3];

    if kind == "original" {
        let Some(file_path) = lib.resolve_file_path(Some(fid), None) else {
            respond_json(req, 404, json!({ "error": "文件不存在" }), origin, port);
            return;
        };
        send_file_with_range(req, &file_path, "application/pdf", origin, port);
        return;
    }

    if kind == "assets" && parts.len() >= 5 {
        let rel = parts[4..].join("/");
        let base = lib
            .profile
            .join("readers")
            .join(fid.to_string())
            .join("assets");
        let candidate = base.join(percent_decode(&rel));
        if let (Ok(canon_base), Ok(canon_file)) = (base.canonicalize(), candidate.canonicalize())
            && canon_file.starts_with(&canon_base)
            && canon_file.is_file()
        {
            let mime = guess_mime(&canon_file);
            send_file_with_range(req, &canon_file, mime, origin, port);
            return;
        }
        respond_json(req, 404, json!({ "error": "资源不存在" }), origin, port);
        return;
    }

    let Ok(sec_idx) = kind.parse::<usize>() else {
        respond_json(req, 400, json!({ "error": "无效章节号" }), origin, port);
        return;
    };
    let enc = query.get("encoding").map(String::as_str);
    match lib.read_for_reader(fid, enc) {
        Ok(book) => {
            let clamped = sec_idx.min(book.sections.len().saturating_sub(1));
            let raw_html = &book.sections[clamped].html;
            let body_html = reader_section_html(raw_html, &book.sections[clamped].title);
            let body_html =
                rewrite_epub_asset_urls(&body_html, fid, token, &book.sections, clamped);
            let page = format!(
                concat!(
                    "<!doctype html><html lang=\"zh-CN\" data-yy-paper=\"kami\" data-yy-mode=\"paginated\" data-yy-paging=\"snap\" data-yy-pending>",
                    "<head><meta charset=\"utf-8\">",
                    "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; media-src 'self' data:; frame-src 'self';\">",
                    "<link rel=\"stylesheet\" href=\"/assets/reader.css?token={token}\">",
                    "<style>html{{filter:brightness(var(--qj-brightness,1))}}body{{max-width:100%}}#yy-content{{letter-spacing:var(--qj-letter-spacing,0px)}}#yy-content p,#yy-content li,#yy-content td{{font-weight:var(--qj-font-weight,400)}}img{{max-width:100%;height:auto}}table{{max-width:100%}}</style>",
                    "</head><body><main id=\"yy-content\" data-section=\"{section}\">{body}</main>",
                    "<script>{bridge}</script>",
                    "<script src=\"/assets/reader.js?token={token}\"></script></body></html>"
                ),
                token = token,
                section = clamped,
                body = body_html,
                bridge = READER_HOST_JS,
            );
            respond_bytes(
                req,
                200,
                page.into_bytes(),
                "text/html; charset=utf-8",
                origin,
                port,
            );
        }
        Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
    }
}

fn handle_post(req: Request, lib: &AppLibrary, path: &str, body: &Value, origin: &str, port: u16) {
    match path {
        "/api/find" => respond_json(req, 200, lib.find(body), origin, port),
        "/api/scan" => match lib.trigger_sync() {
            Ok(v) => respond_json(req, 200, v, origin, port),
            Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
        },
        "/api/pause" => respond_json(req, 200, json!({ "ok": true }), origin, port),
        "/api/retry" => match lib.trigger_sync() {
            Ok(v) => respond_json(req, 200, v, origin, port),
            Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
        },
        "/api/settings" => match lib.update_settings(body) {
            Ok(v) => respond_json(req, 200, v, origin, port),
            Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
        },
        "/api/progress" => {
            let bid = body.get("bid").and_then(Value::as_str).unwrap_or("");
            let prog = body.get("progress").cloned().unwrap_or_else(|| json!({}));
            match lib.save_progress(bid, prog) {
                Ok(v) => respond_json(req, 200, v, origin, port),
                Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
            }
        }
        "/api/marks" => match lib.save_marks(body) {
            Ok(v) => respond_json(req, 200, v, origin, port),
            Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
        },
        "/api/semantic/unload" => respond_json(req, 200, lib.semantic_unload(), origin, port),
        "/api/semantic/build" => match lib.semantic_build() {
            Ok(v) => respond_json(req, 200, v, origin, port),
            Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
        },
        "/api/archive" => {
            let Some(fid) = body.get("fid").and_then(Value::as_u64).map(|x| x as u32) else {
                respond_json(req, 400, json!({ "error": "缺少压缩包编号" }), origin, port);
                return;
            };
            match lib.list_archive(fid) {
                Ok(v) => respond_json(req, 200, v, origin, port),
                Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
            }
        }
        "/api/archive-read" => {
            let Some(fid) = body.get("fid").and_then(Value::as_u64).map(|x| x as u32) else {
                respond_json(req, 400, json!({ "error": "缺少压缩包编号" }), origin, port);
                return;
            };
            let member = body.get("member").and_then(Value::as_str).unwrap_or("");
            match lib.extract_archive_member(fid, member) {
                Ok(v) => respond_json(req, 200, v, origin, port),
                Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
            }
        }
        "/api/reveal" | "/api/open-file" => {
            let fid = body.get("fid").and_then(Value::as_u64).map(|x| x as u32);
            let bid = body.get("bid").and_then(Value::as_str);
            let target = if fid.is_some() || bid.is_some() {
                lib.resolve_file_path(fid, bid)
            } else if body.get("target").and_then(Value::as_str) == Some("profile") {
                Some(lib.profile.clone())
            } else {
                Some(lib.root.clone())
            };
            let Some(target) = target else {
                respond_json(req, 404, json!({ "error": "未找到目标文件" }), origin, port);
                return;
            };
            match open_in_os(&target, path == "/api/reveal") {
                Ok(()) => respond_json(req, 200, json!({ "ok": true }), origin, port),
                Err(e) => respond_json(req, 400, json!({ "error": e }), origin, port),
            }
        }
        _ => respond_json(req, 404, json!({ "error": "接口不存在" }), origin, port),
    }
}

fn send_file_with_range(req: Request, path: &Path, mime: &str, origin: &str, port: u16) {
    let Ok(mut file) = File::open(path) else {
        respond_json(req, 404, json!({ "error": "文件不存在" }), origin, port);
        return;
    };
    let Ok(meta) = file.metadata() else {
        respond_json(
            req,
            500,
            json!({ "error": "无法读取文件信息" }),
            origin,
            port,
        );
        return;
    };
    let size = meta.len();
    let range_hdr = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Range"))
        .map(|h| h.value.as_str().to_string());

    let range = match parse_byte_range(range_hdr.as_deref(), size) {
        Ok(range) => range,
        Err(()) => {
            let mut response = Response::empty(StatusCode(416));
            if let Ok(header) = Header::from_bytes("Content-Range", format!("bytes */{size}")) {
                response.add_header(header);
            }
            let _ = req.respond(with_cors(response, origin, port));
            return;
        }
    };
    let (status, start, len) =
        range.map_or((200, 0, size), |(start, end)| (206, start, end - start + 1));
    if file.seek(SeekFrom::Start(start)).is_err() {
        respond_json(
            req,
            500,
            json!({ "error": "读取文件内容失败" }),
            origin,
            port,
        );
        return;
    }

    let mut resp = Response::new(
        StatusCode(status),
        Vec::new(),
        file.take(len),
        Some(len as usize),
        None,
    );
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()) {
        resp.add_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]) {
        resp.add_header(h);
    }
    if status == 206 {
        let cr = format!("bytes {start}-{}/{size}", start + len - 1);
        if let Ok(h) = Header::from_bytes(&b"Content-Range"[..], cr.as_bytes()) {
            resp.add_header(h);
        }
    }
    let _ = req.respond(with_cors(resp, origin, port));
}

fn parse_byte_range(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(value) = header.and_then(|h| h.strip_prefix("bytes=")) else {
        return Ok(None);
    };
    if value.contains(',') {
        return Ok(None);
    }
    if size == 0 {
        return Err(());
    }
    let (start, end) = value.trim().split_once('-').ok_or(())?;
    if start.is_empty() {
        let suffix: u64 = end.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        return Ok(Some((size.saturating_sub(suffix), size - 1)));
    }
    let start: u64 = start.parse().map_err(|_| ())?;
    let end: u64 = if end.is_empty() {
        size - 1
    } else {
        end.parse::<u64>().map_err(|_| ())?.min(size - 1)
    };
    if start >= size || end < start {
        return Err(());
    }
    Ok(Some((start, end)))
}

fn respond_json(req: Request, status: u16, value: Value, origin: &str, port: u16) {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    respond_bytes(
        req,
        status,
        body,
        "application/json; charset=utf-8",
        origin,
        port,
    );
}

fn respond_bytes(
    req: Request,
    status: u16,
    body: Vec<u8>,
    content_type: &str,
    origin: &str,
    port: u16,
) {
    let mut resp = Response::from_data(body).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()) {
        resp.add_header(h);
    }
    let _ = req.respond(with_cors(resp, origin, port));
}

fn with_cors<R: Read>(mut resp: Response<R>, origin: &str, port: u16) -> Response<R> {
    let local_origin = format!("http://127.0.0.1:{port}");
    if (matches!(
        origin,
        "http://tauri.localhost"
            | "https://tauri.localhost"
            | "tauri://localhost"
            | "http://127.0.0.1:5173"
    ) || origin.starts_with(&local_origin))
        && let Ok(h) = Header::from_bytes(&b"Access-Control-Allow-Origin"[..], origin.as_bytes())
    {
        resp.add_header(h);
    }
    for (k, v) in [
        ("Access-Control-Allow-Headers", "Content-Type, X-Session"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("X-Content-Type-Options", "nosniff"),
    ] {
        if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            resp.add_header(h);
        }
    }
    resp
}

fn reader_section_html(html: &str, title: &str) -> String {
    static HEADING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    if HEADING
        .get_or_init(|| regex::Regex::new(r"(?i)<h[1-6](?:\s|>)").expect("chapter heading pattern"))
        .is_match(html)
    {
        html.to_string()
    } else {
        let title = title
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!("<h2>{title}</h2>{html}")
    }
}

fn rewrite_epub_asset_urls(
    html: &str,
    fid: u32,
    token: &str,
    sections: &[novel_search::ReaderSection],
    current: usize,
) -> String {
    if !html.contains("assets/") && !html.contains("href=\"#") {
        return html.to_string();
    }
    let pattern = regex::Regex::new(r##"(href|src|xlink:href)="(assets/[^"]*|#[^"]*)""##)
        .expect("asset attribute pattern");
    pattern
        .replace_all(html, |capture: &regex::Captures<'_>| {
            let attribute = &capture[1];
            if attribute == "href" && capture[2].starts_with('#') {
                let fragment = &capture[2][1..];
                if !fragment.is_empty()
                    && let Some(source) = sections.get(current)
                    && let Some(index) = sections.iter().position(|s| {
                        s.source_path == source.source_path && html_has_anchor(&s.html, fragment)
                    })
                {
                    return format!(
                        "href=\"#\" data-qj-section=\"{index}\" data-qj-anchor=\"{fragment}\""
                    );
                }
                return capture[0].to_string();
            }
            let asset = capture[2].strip_prefix("assets/").unwrap_or(&capture[2]);
            let (relative, fragment) = asset.split_once('#').unwrap_or((asset, ""));
            let decoded = percent_decode(relative).replace("&amp;", "&");
            if attribute == "href"
                && let Some(index) = sections
                    .iter()
                    .position(|s| {
                        s.source_path.as_deref() == Some(decoded.as_str())
                            && (fragment.is_empty() || html_has_anchor(&s.html, fragment))
                    })
                    .or_else(|| {
                        sections
                            .iter()
                            .position(|s| s.source_path.as_deref() == Some(decoded.as_str()))
                    })
            {
                return format!(
                    "href=\"#\" data-qj-section=\"{index}\" data-qj-anchor=\"{fragment}\""
                );
            }
            let separator = if relative.contains('?') { "&amp;" } else { "?" };
            let fragment = if fragment.is_empty() {
                String::new()
            } else {
                format!("#{fragment}")
            };
            format!(
                "{attribute}=\"/reader/{fid}/assets/{relative}{separator}token={token}{fragment}\""
            )
        })
        .into_owned()
}

fn html_has_anchor(html: &str, fragment: &str) -> bool {
    let fragment = percent_decode(fragment).replace("&amp;", "&");
    let mut escaped = String::new();
    novel_search::format::push_html_escaped(&mut escaped, &fragment);
    html.contains(&format!(" id=\"{escaped}\"")) || html.contains(&format!(" name=\"{escaped}\""))
}

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex_digit(bytes[i + 1]), hex_digit(bytes[i + 2]))
        {
            out.push(high * 16 + low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::net::TcpStream;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct HttpReply {
        status: u16,
        headers: String,
        body: Vec<u8>,
    }
    impl HttpReply {
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).expect("JSON response")
        }
    }

    #[test]
    fn reader_session_serves_dropped_text_and_pdf_without_library_records() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let txt = source.path().join("拖入.txt");
        fs::write(&txt, "第一章 读书\n窗外的风吹动了书页。").unwrap();
        let lib = AppLibrary::start_reader(scratch.path().into());
        let server = Server::http("127.0.0.1:0").unwrap();
        let auth = "X-Session: acceptance-token\r\n";
        let book = lib.open_reader_file(&txt).unwrap()["book"].clone();
        let fid = book["desktop_files"][0]["id"].as_u64().unwrap();
        let meta = request(
            &server,
            &lib,
            "GET",
            &format!("/api/reader?fid={fid}"),
            auth,
            None,
        )
        .json();
        assert!(!meta["sections"].as_array().unwrap().is_empty());
        let page = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{fid}/0?token=acceptance-token"),
            "",
            None,
        );
        assert_eq!(page.status, 200);
        assert!(String::from_utf8_lossy(&page.body).contains("书页"));
        let saved = request(
            &server,
            &lib,
            "POST",
            "/api/progress",
            auth,
            Some(json!({"bid":book["bid"],"progress":{"fid":fid,"page":5}})),
        );
        assert_eq!(saved.status, 200);
        assert!(!scratch.path().join("progress.json").exists());
        let pdf = source.path().join("拖入.pdf");
        let bytes = include_bytes!("../../tests/fixtures/reader-smoke.pdf");
        fs::write(&pdf, bytes).unwrap();
        let book = lib.open_reader_file(&pdf).unwrap()["book"].clone();
        let fid = book["desktop_files"][0]["id"].as_u64().unwrap();
        let pdf = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{fid}/original"),
            "X-Session: acceptance-token\r\nRange: bytes=0-15\r\n",
            None,
        );
        assert_eq!(pdf.status, 206);
        assert_eq!(pdf.body, &bytes[..16]);
        assert!(!scratch.path().join("search_index").exists());
        assert!(!source.path().join("青简数据").exists());
    }

    #[test]
    fn long_book_http_metadata_and_first_last_pages_stay_bounded() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = source.path().join("合成长文件 & 中文.txt");
        let text = format!("{}长书结尾标记🌙", "长段落正文甲乙🌙".repeat(1_000_000));
        fs::write(&path, &text).unwrap();
        let started = std::time::Instant::now();
        let lib = AppLibrary::start_reader(scratch.path().into());
        let fid = lib.open_reader_file(&path).unwrap()["book"]["desktop_files"][0]["id"]
            .as_u64()
            .unwrap();
        let server = Server::http("127.0.0.1:0").unwrap();
        let meta = request(
            &server,
            &lib,
            "GET",
            &format!("/api/reader?fid={fid}"),
            "X-Session: acceptance-token\r\n",
            None,
        )
        .json();
        let sections = meta["sections"].as_array().unwrap();
        assert!(sections.len() > 100);
        assert!(
            sections
                .iter()
                .all(|s| s["chars"].as_u64().unwrap() <= 45_000)
        );
        let first = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{fid}/0?token=acceptance-token"),
            "",
            None,
        );
        assert_eq!(first.status, 200);
        assert!(first.body.len() < 250_000);
        assert!(!String::from_utf8_lossy(&first.body).contains("长书结尾标记"));
        let last = request(
            &server,
            &lib,
            "GET",
            &format!(
                "/reader/{fid}/{}?token=acceptance-token",
                sections.len() - 1
            ),
            "",
            None,
        );
        assert_eq!(last.status, 200);
        assert!(String::from_utf8_lossy(&last.body).contains("长书结尾标记🌙"));
        assert_eq!(fs::metadata(&path).unwrap().len(), text.len() as u64);
        assert!(!scratch.path().join("progress.json").exists());
        eprintln!(
            "synthetic_long_book bytes={} sections={} first_page_bytes={} elapsed_ms={}",
            text.len(),
            sections.len(),
            first.body.len(),
            started.elapsed().as_millis()
        );
    }

    fn request(
        server: &Server,
        lib: &AppLibrary,
        method: &str,
        path: &str,
        headers: &str,
        body: Option<Value>,
    ) -> HttpReply {
        let address = server.server_addr().to_ip().unwrap();
        let body = body
            .map(|v| serde_json::to_string(&v).unwrap())
            .unwrap_or_default();
        let wire = format!(
            "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        );
        std::thread::scope(|scope| {
            let client = scope.spawn(move || {
                let mut socket =
                    TcpStream::connect_timeout(&address, Duration::from_secs(5)).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                socket.write_all(wire.as_bytes()).unwrap();
                let mut raw = Vec::new();
                socket.read_to_end(&mut raw).unwrap();
                let split = raw
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .expect("HTTP response headers");
                let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
                let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
                HttpReply {
                    status,
                    headers,
                    body: raw[split + 4..].to_vec(),
                }
            });
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .expect("HTTP request received");
            handle_request(req, lib, "acceptance-token", address.port());
            client.join().expect("HTTP client completed")
        })
    }

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let mut archive = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, text) in entries {
            archive
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
    }

    #[test]
    fn http_acceptance_epub_zip_pdf_progress_marks_and_search() {
        let root = std::env::temp_dir().join(format!(
            "qingjian_http_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("01_novel.txt"),
            "第一章 起点\n主角初到修仙界，发现银月秘法。\n第二章 出发\n新的故事在这里开始。\n",
        )
        .unwrap();
        write_zip(
            &root.join("02_book.epub"),
            &[
                (
                    "META-INF/container.xml",
                    "<container><rootfiles><rootfile full-path=\"OEBPS/content.opf\"/></rootfiles></container>",
                ),
                (
                    "OEBPS/content.opf",
                    "<package><manifest><item id=\"a\" href=\"a.xhtml\"/><item id=\"b\" href=\"b.xhtml\"/></manifest><spine><itemref idref=\"a\"/><itemref idref=\"b\"/></spine></package>",
                ),
                (
                    "OEBPS/a.xhtml",
                    "<html><body><h1>第一章 山中</h1><p>主角走进青山。</p><a href=\"b.xhtml#note\">阅读注释</a><img src=\"picture.svg\"/></body></html>",
                ),
                (
                    "OEBPS/b.xhtml",
                    "<html><body><h1>第二章 注释</h1><p id=\"note\">银月秘法的注释在这里。</p></body></html>",
                ),
                (
                    "OEBPS/picture.svg",
                    "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\" height=\"10\"/></svg>",
                ),
            ],
        );
        write_zip(
            &root.join("03_archive.zip"),
            &[
                ("合集/甲.txt", "第一章 甲\n主角在青山修炼，获得银月秘法。\n"),
                ("合集/乙.txt", "第一章 乙\n另一位主角到了雪山，踏上归途。\n"),
            ],
        );
        let pdf_bytes = include_bytes!("../../tests/fixtures/reader-smoke.pdf");
        fs::write(root.join("04_book.pdf"), pdf_bytes).unwrap();
        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        for _ in 0..500 {
            if lib.progress_status()["scanning"] == false {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lib.progress_status()["error"], "");
        let server = Server::http("127.0.0.1:0").unwrap();
        let auth = "X-Session: acceptance-token\r\n";
        assert_eq!(
            request(&server, &lib, "GET", "/api/health", "", None).status,
            403
        );
        let health = request(&server, &lib, "GET", "/api/health", auth, None);
        assert_eq!(health.status, 200);
        assert_eq!(health.json()["version"], env!("CARGO_PKG_VERSION"));
        let progress = request(&server, &lib, "GET", "/api/library/progress", auth, None).json();
        for field in ["scanning", "indexing_files", "indexing", "indexing_vectors"] {
            assert_eq!(progress[field], false, "{field}");
        }
        let books = request(
            &server,
            &lib,
            "POST",
            "/api/find",
            auth,
            Some(json!({"q":"","size":40})),
        )
        .json();
        assert_eq!(books["total"], 4);
        let all = request(
            &server,
            &lib,
            "POST",
            "/api/find",
            auth,
            Some(json!({"all_results":true,"size":1,"page":7})),
        )
        .json();
        assert_eq!(all["results"].as_array().unwrap().len(), 4);
        assert_eq!(all["page"], 1);
        let fid = |name: &str| {
            let book = books["results"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["book"]["name"] == name)
                .unwrap();
            let detail = request(
                &server,
                &lib,
                "GET",
                &format!("/api/book?bid={}", book["book"]["bid"].as_str().unwrap()),
                auth,
                None,
            )
            .json();
            detail["book"]["desktop_files"][0]["id"].as_u64().unwrap() as u32
        };
        let epub = fid("02_book");
        let document = request(
            &server,
            &lib,
            "GET",
            &format!("/api/reader?fid={epub}"),
            auth,
            None,
        )
        .json();
        assert_eq!(document["sections"].as_array().unwrap().len(), 2);
        let page = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{epub}/0?token=acceptance-token"),
            "",
            None,
        );
        assert_eq!(page.status, 200);
        let page_html = String::from_utf8(page.body).unwrap();
        assert!(page_html.contains("frame-src 'self'"));
        assert!(page_html.contains("data-qj-section=\"1\" data-qj-anchor=\"note\""));
        assert!(page_html.contains(&format!(
            "/reader/{epub}/assets/OEBPS/picture.svg?token=acceptance-token"
        )));
        let text_fid = fid("01_novel");
        let next = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{text_fid}/1?yy-preview=1&token=acceptance-token"),
            "",
            None,
        );
        assert_eq!(next.status, 200);
        let next_html = String::from_utf8(next.body).unwrap();
        assert!(next_html.contains("第二章 出发"));
        assert!(!next_html.contains("第一章 起点"));
        let picture = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{epub}/assets/OEBPS/picture.svg?token=acceptance-token"),
            "",
            None,
        );
        assert_eq!(picture.status, 200);
        assert!(
            picture
                .headers
                .to_ascii_lowercase()
                .contains("image/svg+xml")
        );
        assert!(String::from_utf8(picture.body).unwrap().starts_with("<svg"));
        let found = request(
            &server,
            &lib,
            "GET",
            &format!("/api/reader-search?fid={epub}&q=%E9%93%B6%E6%9C%88"),
            auth,
            None,
        )
        .json();
        assert_eq!(found["total"], 1);
        assert_eq!(found["results"][0]["section"], 1);
        let pdf = fid("04_book");
        let partial = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{pdf}/original"),
            &format!("{auth}Range: bytes=0-15\r\n"),
            None,
        );
        assert_eq!(partial.status, 206);
        assert_eq!(partial.body, &pdf_bytes[..16]);
        let tail = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{pdf}/original"),
            &format!("{auth}Range: bytes=-12\r\n"),
            None,
        );
        assert_eq!(tail.status, 206);
        assert_eq!(tail.body, &pdf_bytes[pdf_bytes.len() - 12..]);
        let invalid = request(
            &server,
            &lib,
            "GET",
            &format!("/reader/{pdf}/original"),
            &format!("{auth}Range: bytes=999999-\r\n"),
            None,
        );
        assert_eq!(invalid.status, 416);
        assert_eq!(
            request(
                &server,
                &lib,
                "GET",
                &format!("/reader/{pdf}/original"),
                auth,
                None
            )
            .body,
            pdf_bytes
        );
        let archive = fid("03_archive");
        let members = request(
            &server,
            &lib,
            "POST",
            "/api/archive",
            auth,
            Some(json!({"fid":archive})),
        )
        .json();
        assert_eq!(members["members"].as_array().unwrap().len(), 2);
        let mut member_bids = Vec::new();
        for (i, name) in ["合集/甲.txt", "合集/乙.txt"].iter().enumerate() {
            let member = request(
                &server,
                &lib,
                "POST",
                "/api/archive-read",
                auth,
                Some(json!({"fid":archive,"member":name})),
            )
            .json();
            let member_fid = member["fid"].as_u64().unwrap();
            let info = request(
                &server,
                &lib,
                "GET",
                &format!("/api/file?fid={member_fid}"),
                auth,
                None,
            )
            .json();
            let bid = info["bid"].as_str().unwrap().to_string();
            member_bids.push(bid.clone());
            let saved = request(
                &server,
                &lib,
                "POST",
                "/api/progress",
                auth,
                Some(
                    json!({"bid":bid,"progress":{"fid":member_fid,"page":i+3,"_client_revision":i+10,"bookmarks":[{"page":i+1}]}}),
                ),
            );
            assert_eq!(saved.status, 200);
            let reopened = request(
                &server,
                &lib,
                "GET",
                &format!("/api/reader?fid={member_fid}"),
                auth,
                None,
            )
            .json();
            assert_eq!(reopened["progress"]["page"], i + 3);
            assert_eq!(reopened["progress"]["fid"], member_fid);
        }
        assert_ne!(member_bids[0], member_bids[1]);
        let marks = request(&server, &lib, "GET", "/api/marks", auth, None).json();
        let baseline = marks["mine"].clone();
        let mut mine = baseline.clone();
        mine["books"]["b0"] = json!({"like":true,"name":"甲","ts":"1"});
        assert_eq!(
            request(
                &server,
                &lib,
                "POST",
                "/api/marks",
                auth,
                Some(json!({"mine":mine}))
            )
            .json()["revision"],
            1
        );
        let stale = request(
            &server,
            &lib,
            "POST",
            "/api/marks",
            auth,
            Some(json!({"mine":baseline})),
        )
        .json();
        assert_eq!(stale["conflict"], true);
        assert_eq!(stale["mine"]["books"]["b0"]["like"], true);
        assert_eq!(
            request(&server, &lib, "GET", "/api/reader?fid=999999", auth, None).status,
            400
        );
        assert_eq!(
            request(&server, &lib, "GET", "/api/health", auth, None).status,
            200
        );
        drop(server);
        drop(lib);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chapter_title_is_visible_when_source_has_no_heading_and_existing_titles_are_kept_once() {
        assert_eq!(
            reader_section_html("<p>正文</p>", "第二章 <归途>&后记"),
            "<h2>第二章 &lt;归途&gt;&amp;后记</h2><p>正文</p>"
        );
        let html = "<h2><span class=\"s\" data-s=\"0\">第二章 归途</span></h2><p>正文</p>";
        assert_eq!(reader_section_html(html, "第二章 归途"), html);
    }

    #[test]
    fn pdf_ranges_handle_suffixes_and_reject_unsatisfiable_requests() {
        assert_eq!(parse_byte_range(None, 100), Ok(None));
        assert_eq!(parse_byte_range(Some("bytes=0-9"), 100), Ok(Some((0, 9))));
        assert_eq!(parse_byte_range(Some("bytes=90-"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_byte_range(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(
            parse_byte_range(Some("bytes=-1000"), 100),
            Ok(Some((0, 99)))
        );
        for range in [
            "bytes=100-",
            "bytes=20-10",
            "bytes=-0",
            "bytes=bad",
            "bytes=a-5",
        ] {
            assert_eq!(parse_byte_range(Some(range), 100), Err(()), "{range}");
        }
        assert_eq!(parse_byte_range(Some("bytes=0-1"), 0), Err(()));
    }

    #[test]
    fn epub_chapter_links_and_resource_fragments_keep_their_targets() {
        let sections = vec![novel_search::ReaderSection {
            continues_previous: false,
            title: "下一章".into(),
            text: String::new(),
            html: String::new(),
            source_path: Some("OEBPS/next.xhtml".into()),
        }];
        let html = r##"<a href="assets/OEBPS/next.xhtml#note">下一章</a><img src="assets/OEBPS/image.svg#part">"##;
        let rewritten = rewrite_epub_asset_urls(html, 7, "test", &sections, 0);
        assert!(rewritten.contains("data-qj-section=\"0\" data-qj-anchor=\"note\""));
        assert!(rewritten.contains("/reader/7/assets/OEBPS/image.svg?token=test#part"));
        assert_eq!(percent_decode("100%中文%20图.png"), "100%中文 图.png");
    }

    #[test]
    fn links_find_the_fragment_in_the_correct_continuation_section() {
        let sections: Vec<_> = ["<p>开头</p>", "<p id=\"尾注\">注释</p>"]
            .into_iter()
            .map(|html| novel_search::ReaderSection {
                continues_previous: false,
                title: "长章".into(),
                text: String::new(),
                html: html.into(),
                source_path: Some("OEBPS/long.xhtml".into()),
            })
            .collect();
        for link in [
            r##"<a href="#尾注">本章注释</a>"##,
            r##"<a href="assets/OEBPS/long.xhtml#%E5%B0%BE%E6%B3%A8">跨章注释</a>"##,
        ] {
            let rewritten = rewrite_epub_asset_urls(link, 7, "test", &sections, 0);
            assert!(rewritten.contains("data-qj-section=\"1\""), "{rewritten}");
        }
    }
}
