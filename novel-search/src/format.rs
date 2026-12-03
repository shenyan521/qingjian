use anyhow::{anyhow, bail, Context, Result};
use encoding_rs::{BIG5, GB18030, UTF_16BE, UTF_16LE, WINDOWS_1252};
use pulldown_cmark::{html as md_html, Options as MdOptions, Parser as MdParser};
use quick_xml::events::Event;
use quick_xml::Reader as XmlReader;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::ZipArchive;

/// 零外部依赖支持的全部电子书与文本扩展名（小写，不含前导点）。
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "txt", "text", "epub", "docx", "doc", "wps", "wpt", "odt", "pdf", "rtf", "htm", "html",
    "xhtml", "md", "fb2", "zip",
];

/// 单节正文超过该字符数时自动切分续节，避免阅读器单章排版卡顿。
const MAX_SECTION_CHARS: usize = 45_000;

/// 识别出的实际文档格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookFormat {
    Txt,
    Epub,
    Docx,
    Doc,
    Odt,
    Pdf,
    Rtf,
    Html,
    Markdown,
    Fb2,
    Zip,
}

impl BookFormat {
    /// 返回小写格式名（供清单存储、前端标签与筛选使用）。
    pub fn as_str(self) -> &'static str {
        match self {
            BookFormat::Txt => "txt",
            BookFormat::Epub => "epub",
            BookFormat::Docx => "docx",
            BookFormat::Doc => "doc",
            BookFormat::Odt => "odt",
            BookFormat::Pdf => "pdf",
            BookFormat::Rtf => "rtf",
            BookFormat::Html => "html",
            BookFormat::Markdown => "md",
            BookFormat::Fb2 => "fb2",
            BookFormat::Zip => "zip",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "epub" => BookFormat::Epub,
            "docx" => BookFormat::Docx,
            "doc" | "wps" | "wpt" => BookFormat::Doc,
            "odt" => BookFormat::Odt,
            "pdf" => BookFormat::Pdf,
            "rtf" => BookFormat::Rtf,
            "htm" | "html" | "xhtml" => BookFormat::Html,
            "md" => BookFormat::Markdown,
            "fb2" => BookFormat::Fb2,
            "zip" => BookFormat::Zip,
            _ => BookFormat::Txt,
        }
    }

    /// 是否支持零拷贝 `Mmap` 原始字节直扫（仅纯文本 TXT）。
    #[inline]
    pub fn supports_direct_mmap_scan(self) -> bool {
        matches!(self, BookFormat::Txt)
    }

    #[inline]
    pub fn is_archive(self) -> bool {
        matches!(self, BookFormat::Zip)
    }
}

/// 纯文本解码后识别出的编码类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Gb18030,
    Big5,
    Utf16Le,
    Utf16Be,
    Mixed,
}

impl TextEncoding {
    pub fn as_str(self) -> &'static str {
        match self {
            TextEncoding::Utf8 => "utf-8",
            TextEncoding::Gb18030 => "gb18030",
            TextEncoding::Big5 => "big5",
            TextEncoding::Utf16Le => "utf-16le",
            TextEncoding::Utf16Be => "utf-16be",
            TextEncoding::Mixed => "mixed",
        }
    }
}

/// 面向阅读器的单个章节结构。
#[derive(Debug, Clone)]
pub struct ReaderSection {
    /// This piece continues the same paragraph across an artificial layout split.
    pub continues_previous: bool,
    pub title: String,
    pub html: String,
    pub text: String,
    pub source_path: Option<String>,
}

/// 面向阅读器的完整解析结果。
#[derive(Debug, Clone)]
pub struct ParsedBook {
    pub title: String,
    /// `"html"` 或 `"pdf"`
    pub kind: String,
    pub format: BookFormat,
    pub encoding: String,
    pub sections: Vec<ReaderSection>,
}

/// 面向全文索引的轻量提取结果。
#[derive(Debug, Clone)]
pub struct ExtractedIndexText {
    pub text: String,
    pub format: BookFormat,
    /// 仅当 `format == Txt` 且纯 UTF-8 时为 `true`（启用 `Mmap` 零拷贝 UTF-8 SIMD 直扫）
    pub is_utf8_raw: bool,
    /// 仅当 `format == Txt` 且严格 GB18030 时为 `true`（启用 `Mmap` 局部 512B 窗口直扫）
    pub is_gb18030_raw: bool,
}

/// ZIP 压缩包内的书籍条目元数据。
#[derive(Debug, Clone)]
pub struct ZipBookMember {
    pub name: String,
    pub size: u64,
}

/// 判断扩展名是否属于受支持的书籍格式（忽略大小写）。
#[inline]
pub fn is_supported_book_extension(ext: &str) -> bool {
    SUPPORTED_EXTENSIONS
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
}

/// 清理文件名末尾重复的 `.txt` 后缀，生成干净书名。
pub fn clean_book_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未命名");
    let mut s = stem;
    while let Some(stripped) = s
        .strip_suffix(".txt")
        .or_else(|| s.strip_suffix(".TXT"))
        .or_else(|| s.strip_suffix(".Txt"))
    {
        if stripped.is_empty() {
            break;
        }
        s = stripped;
    }
    s.to_string()
}

/// 根据文件魔数（前 512 字节）+ ZIP 结构 + 扩展名精准探测真实格式，防止伪扩展名误判。
pub fn detect_book_format(path: &Path) -> Result<BookFormat> {
    let mut file = File::open(path).with_context(|| format!("无法打开文件: {}", path.display()))?;
    let mut header = [0u8; 512];
    let n = file.read(&mut header)?;
    if n == 0 {
        bail!("文件为空，没有可读取的正文");
    }
    let head = &header[..n];
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // 1. 强魔数优先
    if head.starts_with(b"%PDF-") {
        return Ok(BookFormat::Pdf);
    }
    let trimmed_head = trim_ascii_ws(head);
    if trimmed_head.starts_with(b"{\\rtf") {
        return Ok(BookFormat::Rtf);
    }
    if head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return Ok(BookFormat::Doc);
    }
    if head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"PK\x05\x06")
        || head.starts_with(b"PK\x07\x08")
    {
        if let Ok(kind) = inspect_zip_container(path) {
            return Ok(kind);
        }
    }
    if starts_with_ignore_ascii_case(trimmed_head, b"<!doctype html")
        || starts_with_ignore_ascii_case(trimmed_head, b"<html")
        || starts_with_ignore_ascii_case(trimmed_head, b"<body")
    {
        return Ok(BookFormat::Html);
    }

    // 2. 伪扩展名保护：后缀为 Word/PDF/ODT 但既不是 PK 也不是 %PDF- 也不是 OLE2 -> 按纯文本处理
    if matches!(
        ext.as_str(),
        "pdf" | "doc" | "docx" | "wps" | "wpt" | "odt" | "epub"
    ) {
        return Ok(BookFormat::Txt);
    }

    // 3. 常规扩展名回退
    Ok(match ext.as_str() {
        "htm" | "html" | "xhtml" => BookFormat::Html,
        "md" => BookFormat::Markdown,
        "rtf" => BookFormat::Rtf,
        "fb2" => BookFormat::Fb2,
        "zip" => BookFormat::Zip,
        _ => BookFormat::Txt,
    })
}

fn inspect_zip_container(path: &Path) -> Result<BookFormat> {
    let file = File::open(path)?;
    let archive = ZipArchive::new(file)?;
    let mut has_word = false;
    let mut has_epub = false;
    let mut has_odt = false;
    for name in archive.file_names() {
        if name == "word/document.xml" {
            has_word = true;
            break;
        } else if name == "META-INF/container.xml" {
            has_epub = true;
            break;
        } else if name == "content.xml" {
            has_odt = true;
        }
    }
    if has_word {
        Ok(BookFormat::Docx)
    } else if has_epub {
        Ok(BookFormat::Epub)
    } else if has_odt {
        Ok(BookFormat::Odt)
    } else {
        Ok(BookFormat::Zip)
    }
}

/// 智能解码纯文本字节流：
/// 支持显式编码、UTF-16 LE/BE（BOM 及启发式）、UTF-8（含 BOM）、GB18030、Big5、
/// 混合编码逐行恢复，以及脏控制字符（NUL/EOT）清洗与二进制文件拦截。
pub fn decode_text_smart(
    raw: &[u8],
    forced_encoding: Option<&str>,
) -> Result<(String, TextEncoding)> {
    if raw.is_empty() {
        bail!("文件为空，没有可读取的正文");
    }

    // 0. 若阅读器用户手动指定了编码
    if let Some(enc_name) = forced_encoding.filter(|s| !s.trim().is_empty()) {
        let lower = enc_name.trim().to_ascii_lowercase();
        let (decoded, enc) = match lower.as_str() {
            "utf-8" | "utf8" => {
                let bytes = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
                (
                    String::from_utf8_lossy(bytes).into_owned(),
                    TextEncoding::Utf8,
                )
            }
            "gb18030" | "gbk" | "gb2312" => {
                let (cow, _, _) = GB18030.decode(raw);
                (cow.into_owned(), TextEncoding::Gb18030)
            }
            "big5" => {
                let (cow, _, _) = BIG5.decode(raw);
                (cow.into_owned(), TextEncoding::Big5)
            }
            "utf-16le" | "utf16le" | "utf-16" | "utf16" => {
                let bytes = raw.strip_prefix(&[0xFF, 0xFE]).unwrap_or(raw);
                let (cow, _, _) = UTF_16LE.decode(bytes);
                (cow.into_owned(), TextEncoding::Utf16Le)
            }
            "utf-16be" | "utf16be" => {
                let bytes = raw.strip_prefix(&[0xFE, 0xFF]).unwrap_or(raw);
                let (cow, _, _) = UTF_16BE.decode(bytes);
                (cow.into_owned(), TextEncoding::Utf16Be)
            }
            _ => {
                let (cow, _, _) = GB18030.decode(raw);
                (cow.into_owned(), TextEncoding::Gb18030)
            }
        };
        return Ok((clean_control_chars(decoded)?, enc));
    }

    // 1. UTF-16 BOM
    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(rest);
        return Ok((
            clean_control_chars(cow.into_owned())?,
            TextEncoding::Utf16Le,
        ));
    }
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(rest);
        return Ok((
            clean_control_chars(cow.into_owned())?,
            TextEncoding::Utf16Be,
        ));
    }

    // BOM-less UTF-16 ASCII is also valid UTF-8 containing NULs. Detect
    // the byte order before the UTF-8 fast path or control-byte cleanup.
    let utf8_slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let strict_utf8 = std::str::from_utf8(utf8_slice);
    let probe4k = &raw[..raw.len().min(4000)];
    let probe1k = &raw[..raw.len().min(1000)];
    let pairs = probe1k.len() / 2;
    let even_nuls = probe1k
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|p| p[0] == 0)
        .count();
    let odd_nuls = probe1k
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|p| p[1] == 0)
        .count();
    // Valid UTF-8 with a few dirty NULs needs stronger evidence than a failed
    // UTF-8 decode; otherwise short ordinary text is misread as wide characters.
    let ratio = if strict_utf8.is_ok() { 3 } else { 1 };
    let be = memchr::memmem::find(probe4k, b"\x00\r\x00\n").is_some()
        || (raw.len().is_multiple_of(2)
            && even_nuls >= 2
            && even_nuls * 4 >= pairs * ratio
            && even_nuls > odd_nuls * 3);
    let le = memchr::memmem::find(probe4k, b"\r\x00\n\x00").is_some()
        || (raw.len().is_multiple_of(2)
            && odd_nuls >= 2
            && odd_nuls * 4 >= pairs * ratio
            && odd_nuls > even_nuls * 3);
    if !raw.starts_with(&[0xEF, 0xBB, 0xBF]) && (be || le) {
        let (cow, _, _) = if be { UTF_16BE } else { UTF_16LE }.decode(raw);
        return Ok((
            clean_control_chars(cow.into_owned())?,
            if be {
                TextEncoding::Utf16Be
            } else {
                TextEncoding::Utf16Le
            },
        ));
    }

    // 2. UTF-8 BOM + 严格 UTF-8
    if let Ok(s) = strict_utf8 {
        return Ok((clean_control_chars(s.to_string())?, TextEncoding::Utf8));
    }

    let nul_count_1k = probe1k.iter().filter(|&&b| b == 0).count();

    // 若不是 UTF-16 但头部存在较多 NUL 字节，直接拦截为二进制非纯文本
    if nul_count_1k > 8 {
        bail!("文件不是可识别的纯文本（包含二进制 NUL 字节）");
    }

    // 4. 检测是否同时混含「纯多字节 UTF-8 行」与「非 UTF-8 传统编码行」
    if looks_like_mixed_utf8_and_legacy(utf8_slice) {
        let mixed = decode_mixed_lines(utf8_slice);
        let bad_chars = mixed.chars().filter(|&c| c == '\u{FFFD}').count();
        if bad_chars <= (mixed.chars().count() / 100).max(2) {
            return Ok((clean_control_chars(mixed)?, TextEncoding::Mixed));
        }
    }

    // 5. 严格 GB18030 与 Big5 联合判别（仅在 8KB 采样明显倾向 Big5 或 GB18030 报错时才解码 Big5，避免大文件双重分配）
    if prefers_big5_over_gb18030(utf8_slice) {
        let (big5_cow, _, big5_had_err) = BIG5.decode(utf8_slice);
        if !big5_had_err {
            return Ok((
                clean_control_chars(big5_cow.into_owned())?,
                TextEncoding::Big5,
            ));
        }
    }
    let (gb_cow, _, gb_had_err) = GB18030.decode(utf8_slice);
    if !gb_had_err {
        return Ok((
            clean_control_chars(gb_cow.into_owned())?,
            TextEncoding::Gb18030,
        ));
    }
    let (big5_cow, _, big5_had_err) = BIG5.decode(utf8_slice);
    if !big5_had_err {
        return Ok((
            clean_control_chars(big5_cow.into_owned())?,
            TextEncoding::Big5,
        ));
    }

    // 6. 混合编码逐行恢复（应对同一 TXT 内混存 UTF-8 与 GBK/Big5 行的老网文）
    let mixed = decode_mixed_lines(utf8_slice);
    let bad_chars = mixed.chars().filter(|&c| c == '\u{FFFD}').count();
    if bad_chars <= (mixed.chars().count() / 100).max(2) {
        return Ok((clean_control_chars(mixed)?, TextEncoding::Mixed));
    }

    // 7. 兜底：若 GB18030 仅含极少量损坏字节，仍尽量可读
    let gb_bad = gb_cow.chars().filter(|&c| c == '\u{FFFD}').count();
    if gb_bad <= (gb_cow.chars().count() / 50).max(4) {
        return Ok((
            clean_control_chars(gb_cow.into_owned())?,
            TextEncoding::Gb18030,
        ));
    }

    bail!("无法可靠解码此文件，已尝试 UTF-8、GB18030、Big5 与 UTF-16")
}

/// 判断前 8KB 样本中双字节序列的尾字节分布是否显著符合 Big5 繁体特征。
fn prefers_big5_over_gb18030(data: &[u8]) -> bool {
    let sample = &data[..data.len().min(8192)];
    let mut high_trail = 0usize;
    let mut big5_low_trail = 0usize;
    let mut i = 0usize;
    while i < sample.len() {
        let b = sample[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        if i + 1 >= sample.len() {
            break;
        }
        let b2 = sample[i + 1];
        if (0xA1..=0xF7).contains(&b) && (0xA1..=0xFE).contains(&b2) {
            high_trail += 1;
        } else if (0xA1..=0xC6).contains(&b) && (0x40..=0x7E).contains(&b2) {
            big5_low_trail += 1;
        }
        i += 2;
    }
    let total = high_trail + big5_low_trail;
    total >= 4 && big5_low_trail * 5 > total
}

/// 快速检测文件前 16KB 是否同时存在「合法多字节 UTF-8 行」与「非 UTF-8 行」。
fn looks_like_mixed_utf8_and_legacy(data: &[u8]) -> bool {
    let sample = &data[..data.len().min(16_384)];
    let mut has_utf8_cjk_line = false;
    let mut has_non_utf8_line = false;
    for line in sample.split(|&b| b == b'\n') {
        if line.iter().all(|&b| b < 0x80) {
            continue;
        }
        match std::str::from_utf8(line) {
            Ok(s) => {
                if s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
                    has_utf8_cjk_line = true;
                }
            }
            Err(_) => {
                has_non_utf8_line = true;
            }
        }
        if has_utf8_cjk_line && has_non_utf8_line {
            return true;
        }
    }
    false
}

/// 逐行尝试 UTF-8 -> GB18030 -> Big5 严格解码，恢复混合编码老文本。
fn decode_mixed_lines(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len());
    for line in data.split_inclusive(|&b| b == b'\n') {
        if let Ok(s) = std::str::from_utf8(line) {
            out.push_str(s);
            continue;
        }
        if prefers_big5_over_gb18030(line) {
            let (big5, _, errors) = BIG5.decode(line);
            if !errors {
                out.push_str(&big5);
                continue;
            }
        }
        let (gb, _, gb_err) = GB18030.decode(line);
        if !gb_err {
            out.push_str(&gb);
            continue;
        }
        let (b5, _, b5_err) = BIG5.decode(line);
        if !b5_err {
            out.push_str(&b5);
            continue;
        }
        out.push_str(&gb);
    }
    out
}

/// 清洗老旧 TXT 偶发的 `\x00-\x08` / `\x0E-\x1F` 脏控制字节；若过多则拒绝为二进制文件。
fn clean_control_chars(text: String) -> Result<String> {
    let bad_count = text.bytes().filter(|&b| is_bad_control_byte(b)).count();
    if bad_count == 0 {
        return Ok(text);
    }
    let threshold = (text.len() / 100).max(10);
    if bad_count > threshold {
        bail!("文本包含过多二进制控制字符（{} 个）", bad_count);
    }
    Ok(text
        .chars()
        .filter(|&c| {
            let cp = c as u32;
            cp >= 32 || matches!(c, '\n' | '\r' | '\t' | '\x0b' | '\x0c')
        })
        .collect())
}

#[inline]
fn is_bad_control_byte(b: u8) -> bool {
    b < 0x09 || (0x0E..0x20).contains(&b)
}

/// 为全文索引提取纯文本（仅读取，绝不写入任何缓存文件或修改源文件）。
pub fn extract_index_text(path: &Path) -> Result<ExtractedIndexText> {
    let format = detect_book_format(path)?;
    match format {
        BookFormat::Zip => Ok(ExtractedIndexText {
            text: String::new(),
            format,
            is_utf8_raw: false,
            is_gb18030_raw: false,
        }),
        BookFormat::Txt => {
            let raw = fs::read(path)?;
            let (text, enc) = decode_text_smart(&raw, None)?;
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: matches!(enc, TextEncoding::Utf8),
                is_gb18030_raw: matches!(enc, TextEncoding::Gb18030),
            })
        }
        BookFormat::Epub => {
            let sections = parse_epub_sections(path, None)?;
            let text = join_section_texts(&sections);
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Docx => {
            let text = extract_docx_text(path)?;
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Odt => {
            let text = extract_odt_text(path)?;
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Doc => {
            let text = extract_ole_doc_text(path)?;
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Html => {
            let raw = fs::read(path)?;
            let (decoded, _) = decode_text_smart(&raw, None)?;
            let (_, text) = sanitize_and_extract_html(&decoded, "");
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Markdown => {
            let raw = fs::read(path)?;
            let (decoded, _) = decode_text_smart(&raw, None)?;
            let html = markdown_to_html(&decoded);
            let (_, text) = sanitize_and_extract_html(&html, "");
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Rtf => {
            let raw = fs::read(path)?;
            let text = rtf_to_plain_text(&raw);
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Fb2 => {
            let raw = fs::read(path)?;
            let (decoded, _) = decode_text_smart(&raw, None)?;
            let text = extract_fb2_text(&decoded)?;
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
        BookFormat::Pdf => {
            let text = extract_pdf_text(path).unwrap_or_default();
            Ok(ExtractedIndexText {
                text,
                format,
                is_utf8_raw: false,
                is_gb18030_raw: false,
            })
        }
    }
}

/// 为阅读器完整解析电子书（按章节切分、生成带句级锚点 `data-s` 的安全 HTML，必要时解出 EPUB 图片资源）。
pub fn extract_for_reader(
    path: &Path,
    assets_cache_dir: Option<&Path>,
    forced_encoding: Option<&str>,
) -> Result<ParsedBook> {
    let long_path = crate::manifest::to_long_path(path);
    let path = long_path.as_path();
    let format = detect_book_format(path)?;
    let title = clean_book_stem(path);

    match format {
        BookFormat::Zip => bail!("压缩包请先选择包内书籍文件再阅读"),
        BookFormat::Pdf => {
            let doc = lopdf::Document::load(path)
                .with_context(|| format!("无法打开 PDF: {}", path.display()))?;
            if doc.is_encrypted() {
                bail!("PDF 已加密，需要密码");
            }
            let page_count = doc.get_pages().len().max(1);
            let sections = (1..=page_count)
                .map(|i| ReaderSection {
                    continues_previous: false,
                    title: format!("第 {i} 页"),
                    html: String::new(),
                    text: String::new(),
                    source_path: None,
                })
                .collect();
            Ok(ParsedBook {
                title,
                kind: "pdf".to_string(),
                format,
                encoding: "binary".to_string(),
                sections,
            })
        }
        BookFormat::Epub => {
            let sections = parse_epub_sections(path, assets_cache_dir)?;
            if sections.is_empty() {
                bail!("EPUB 没有可读取的章节");
            }
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: "utf-8".to_string(),
                sections,
            })
        }
        BookFormat::Docx => {
            let text = extract_docx_text(path)?;
            let sections = split_text_into_sections(&text, &title, true)?;
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: "utf-8".to_string(),
                sections,
            })
        }
        BookFormat::Odt => {
            let text = extract_odt_text(path)?;
            let sections = split_text_into_sections(&text, &title, true)?;
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: "utf-8".to_string(),
                sections,
            })
        }
        BookFormat::Doc => {
            let text = extract_ole_doc_text(path)?;
            let sections = split_text_into_sections(&text, &title, true)?;
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: "utf-16le".to_string(),
                sections,
            })
        }
        BookFormat::Html => {
            let raw = fs::read(path)?;
            let (decoded, enc) = decode_text_smart(&raw, forced_encoding)?;
            let (safe_html, text) = sanitize_and_extract_html(&decoded, "");
            if text.trim().is_empty() {
                bail!("HTML 文档没有可读取的正文");
            }
            Ok(ParsedBook {
                title: title.clone(),
                kind: "html".to_string(),
                format,
                encoding: enc.as_str().to_string(),
                sections: split_html_section(ReaderSection {
                    continues_previous: false,
                    source_path: None,
                    title,
                    html: safe_html,
                    text,
                }),
            })
        }
        BookFormat::Markdown => {
            let raw = fs::read(path)?;
            let (decoded, enc) = decode_text_smart(&raw, forced_encoding)?;
            let rendered = markdown_to_html(&decoded);
            let (safe_html, text) = sanitize_and_extract_html(&rendered, "");
            if text.trim().is_empty() {
                bail!("Markdown 文档没有可读取的正文");
            }
            Ok(ParsedBook {
                title: title.clone(),
                kind: "html".to_string(),
                format,
                encoding: enc.as_str().to_string(),
                sections: split_html_section(ReaderSection {
                    continues_previous: false,
                    source_path: None,
                    title,
                    html: safe_html,
                    text,
                }),
            })
        }
        BookFormat::Rtf => {
            let raw = fs::read(path)?;
            let text = rtf_to_plain_text(&raw);
            let sections = split_text_into_sections(&text, &title, true)?;
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: "rtf".to_string(),
                sections,
            })
        }
        BookFormat::Fb2 => {
            let raw = fs::read(path)?;
            let (decoded, enc) = decode_text_smart(&raw, forced_encoding)?;
            let text = extract_fb2_text(&decoded)?;
            let sections = split_text_into_sections(&text, &title, true)?;
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: enc.as_str().to_string(),
                sections,
            })
        }
        BookFormat::Txt => {
            let raw = fs::read(path)?;
            let (text, enc) = decode_text_smart(&raw, forced_encoding)?;
            let sections = split_text_into_sections(&text, &title, true)?;
            Ok(ParsedBook {
                title,
                kind: "html".to_string(),
                format,
                encoding: enc.as_str().to_string(),
                sections,
            })
        }
    }
}

/// 列出 `.zip` 压缩包内所有受支持的书籍条目（零外部 7-Zip 依赖）。
pub fn list_zip_members(path: &Path) -> Result<Vec<ZipBookMember>> {
    let file = File::open(path).with_context(|| format!("无法打开压缩包: {}", path.display()))?;
    let mut archive = ZipArchive::new(file).context("无法解析 ZIP 压缩包")?;
    let mut members = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if is_supported_book_extension(ext)
            && !ext.eq_ignore_ascii_case("zip")
            && sanitize_relative_path(&name).is_some()
        {
            members.push(ZipBookMember {
                name,
                size: entry.size(),
            });
        }
    }
    Ok(members)
}

/// 将 `.zip` 中指定书籍条目安全解压至缓存目录（防 Zip-Slip 路径穿越）。
pub fn extract_zip_member(zip_path: &Path, member_name: &str, dest_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dest_dir)?;
    let safe_rel = sanitize_relative_path(member_name)
        .ok_or_else(|| anyhow!("压缩包成员路径非法: {member_name}"))?;
    let dest_path = dest_dir.join(&safe_rel);
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut entry = archive
        .by_name(member_name)
        .with_context(|| format!("压缩包内未找到: {member_name}"))?;
    copy_reader_asset(&mut entry, &dest_path)?;
    Ok(dest_path)
}

// Publish only complete, CRC-checked extraction results. A failed read must not
// truncate a previously usable cache file.
fn copy_reader_asset(mut source: impl Read, destination: &Path) -> Result<()> {
    static NEXT_COPY: AtomicU64 = AtomicU64::new(0);
    let destination = crate::manifest::to_long_path(destination);
    let mut temporary = destination.as_os_str().to_os_string();
    temporary.push(format!(
        ".extract.{}.{}",
        std::process::id(),
        NEXT_COPY.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = PathBuf::from(temporary);
    let copied = (|| -> Result<()> {
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        std::io::copy(&mut source, &mut out)?;
        drop(out);
        fs::rename(&temporary, &destination)?;
        Ok(())
    })();
    if copied.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    copied
}

/// 将纯文本按章节标题与 45,000 字上限切分为适合阅读器翻页/滚动的章节列表。
pub fn split_text_into_sections(
    text: &str,
    default_title: &str,
    render_html: bool,
) -> Result<Vec<ReaderSection>> {
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\x07', "\t")
        .replace('\x0b', "\n");

    let mut sections: Vec<ReaderSection> = Vec::new();
    let mut cur_title = default_title.to_string();
    let mut cur_html = String::new();
    let mut cur_text = String::new();
    let mut cur_chars = 0usize;
    let mut sentence_idx = 0usize;
    let mut continues_previous = false;

    let flush = |sections: &mut Vec<ReaderSection>,
                 title: &str,
                 html_buf: &mut String,
                 text_buf: &mut String,
                 chars: &mut usize,
                 s_idx: &mut usize,
                 joined: &mut bool| {
        if !text_buf.is_empty() {
            sections.push(ReaderSection {
                continues_previous: *joined,
                source_path: None,
                title: title.to_string(),
                html: std::mem::take(html_buf),
                text: std::mem::take(text_buf),
            });
            *chars = 0;
            *s_idx = 0;
            *joined = false;
        }
    };

    for raw_line in normalized.split('\n') {
        let line = raw_line
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '\x00'
                        | '\x01'
                        | '\x02'
                        | '\x08'
                        | '\x0c'
                        | '\x13'
                        | '\x14'
                        | '\x15'
                        | ' '
                        | '\t'
                        | '\u{3000}'
                )
            })
            .trim_end();
        if line.is_empty() {
            continue;
        }

        let is_heading = is_section_heading(line);
        if is_heading {
            flush(
                &mut sections,
                &cur_title,
                &mut cur_html,
                &mut cur_text,
                &mut cur_chars,
                &mut sentence_idx,
                &mut continues_previous,
            );
            cur_title = line.to_string();
        }

        // Preserve existing paragraph-based section/sentence addresses for books
        // without oversized lines. Only long paragraphs require new boundaries.
        let oversized = line.chars().count() > MAX_SECTION_CHARS;
        if !is_heading && (cur_chars > MAX_SECTION_CHARS || (oversized && !cur_text.is_empty())) {
            flush(
                &mut sections,
                &cur_title,
                &mut cur_html,
                &mut cur_text,
                &mut cur_chars,
                &mut sentence_idx,
                &mut continues_previous,
            );
            let base = cur_title.split(" · ").next().unwrap_or(default_title);
            cur_title = format!("{base} · 续");
        }
        let mut rest = line;
        while !rest.is_empty() {
            let (end, chars) = rest
                .char_indices()
                .nth(MAX_SECTION_CHARS)
                .map(|(end, _)| (end, MAX_SECTION_CHARS))
                .unwrap_or_else(|| (rest.len(), rest.chars().count()));
            if rest.len() != line.len() {
                flush(
                    &mut sections,
                    &cur_title,
                    &mut cur_html,
                    &mut cur_text,
                    &mut cur_chars,
                    &mut sentence_idx,
                    &mut continues_previous,
                );
                continues_previous = true;
                let base = cur_title.split(" · ").next().unwrap_or(default_title);
                cur_title = format!("{base} · 续");
            }
            if !cur_text.is_empty() {
                cur_text.push('\n');
            }
            cur_text.push_str(&rest[..end]);
            cur_chars += chars;

            if render_html {
                let tag = if is_heading { "h2" } else { "p" };
                cur_html.push('<');
                cur_html.push_str(tag);
                cur_html.push_str("><span class=\"s\" data-s=\"");
                cur_html.push_str(&sentence_idx.to_string());
                cur_html.push_str("\">");
                push_html_escaped(&mut cur_html, &rest[..end]);
                cur_html.push_str("</span></");
                cur_html.push_str(tag);
                cur_html.push('>');
                sentence_idx += 1;
            }
            rest = &rest[end..];
        }
    }

    flush(
        &mut sections,
        &cur_title,
        &mut cur_html,
        &mut cur_text,
        &mut cur_chars,
        &mut sentence_idx,
        &mut continues_previous,
    );

    if sections.is_empty() {
        bail!("文档没有可读取的正文");
    }
    Ok(sections)
}

/// 识别中英文章节标题（用于阅读器自动分章目录）。
fn is_section_heading(line: &str) -> bool {
    let char_count = line.chars().count();
    if char_count == 0 || char_count > 80 {
        return false;
    }
    if crate::searcher::is_chapter_title_line(line) {
        return true;
    }
    if matches!(
        line,
        "序" | "序章" | "序言" | "前言" | "楔子" | "引子" | "后记" | "尾声" | "终章"
    ) || line.starts_with("番外")
    {
        return char_count <= 50;
    }
    let lower = line.to_ascii_lowercase();
    for prefix in ["chapter ", "part ", "book "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            {
                return true;
            }
        }
    }
    false
}

/// 解析 DOCX (`word/document.xml`) 提取段落纯文本。
fn extract_docx_text(path: &Path) -> Result<String> {
    const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).context("DOCX ZIP 结构损坏")?;
    let mut xml_bytes = Vec::new();
    archive
        .by_name("word/document.xml")
        .context("DOCX 缺少 word/document.xml")?
        .take(MAX_DOCX_XML_BYTES)
        .read_to_end(&mut xml_bytes)?;

    let mut reader = XmlReader::from_reader(xml_bytes.as_slice());
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut cur_para = String::new();
    let mut in_p = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                b"p" => {
                    in_p = true;
                    cur_para.clear();
                }
                b"br" | b"cr" if in_p => cur_para.push('\n'),
                b"tab" if in_p => cur_para.push('\t'),
                _ => {}
            },
            Ok(Event::Empty(e)) => match local_name(e.name().as_ref()) {
                b"br" | b"cr" if in_p => cur_para.push('\n'),
                b"tab" if in_p => cur_para.push('\t'),
                _ => {}
            },
            Ok(Event::Text(e)) if in_p => {
                if let Ok(t) = e.unescape() {
                    cur_para.push_str(&t);
                }
            }
            Ok(Event::End(e)) if local_name(e.name().as_ref()) == b"p" => {
                if !cur_para.trim().is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(cur_para.trim_end());
                }
                cur_para.clear();
                in_p = false;
            }
            Ok(Event::Eof) => break,
            Err(e) => bail!("DOCX XML 解析失败: {e}"),
            _ => {}
        }
        buf.clear();
    }

    if out.trim().is_empty() {
        bail!("DOCX 文档没有可读取的正文");
    }
    Ok(out)
}

/// 解析 ODT (`content.xml`) 提取段落纯文本。
fn extract_odt_text(path: &Path) -> Result<String> {
    const MAX_ODT_XML_BYTES: u64 = 64 * 1024 * 1024;
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).context("ODT ZIP 结构损坏")?;
    let mut xml_bytes = Vec::new();
    archive
        .by_name("content.xml")
        .context("ODT 缺少 content.xml")?
        .take(MAX_ODT_XML_BYTES)
        .read_to_end(&mut xml_bytes)?;

    let mut reader = XmlReader::from_reader(xml_bytes.as_slice());
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut cur_para = String::new();
    let mut depth = 0usize;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if matches!(name, b"p" | b"h") {
                    depth += 1;
                    if depth == 1 {
                        cur_para.clear();
                    }
                } else if name == b"line-break" && depth > 0 {
                    cur_para.push('\n');
                }
            }
            Ok(Event::Empty(e)) if depth > 0 => match local_name(e.name().as_ref()) {
                b"line-break" => cur_para.push('\n'),
                b"tab" => cur_para.push('\t'),
                b"s" => cur_para.push(' '),
                _ => {}
            },
            Ok(Event::Text(e)) if depth > 0 => {
                if let Ok(t) = e.unescape() {
                    cur_para.push_str(&t);
                }
            }
            Ok(Event::End(e)) if matches!(local_name(e.name().as_ref()), b"p" | b"h") => {
                if depth == 1 && !cur_para.trim().is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(cur_para.trim_end());
                    cur_para.clear();
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => bail!("ODT XML 解析失败: {e}"),
            _ => {}
        }
        buf.clear();
    }

    if out.trim().is_empty() {
        bail!("ODT 文档没有可读取的正文");
    }
    Ok(out)
}

/// 纯 Rust 解析旧版 Word/WPS OLE2 二进制文档（`WordDocument` + `0Table`/`1Table` CLX Piece Table）。
fn extract_ole_doc_text(path: &Path) -> Result<String> {
    let file = File::open(path)?;
    let mut comp = cfb::CompoundFile::open(file).context("无法解析 OLE2 文档结构")?;

    let mut word = Vec::new();
    if comp.exists("WordDocument") {
        comp.open_stream("WordDocument")?.read_to_end(&mut word)?;
    } else if comp.exists("/WordDocument") {
        comp.open_stream("/WordDocument")?.read_to_end(&mut word)?;
    } else {
        bail!("此旧版 OLE 文档缺少 WordDocument 正文流");
    }

    if word.len() < 64 {
        bail!("WordDocument 流长度不足");
    }

    let flags = read_u16_le(&word, 10)?;
    if (flags & 0x0100) != 0 {
        bail!("文档已加密，需要密码");
    }

    let table_name = if (flags & 0x0200) != 0 {
        "1Table"
    } else {
        "0Table"
    };
    let mut table = Vec::new();
    if comp.exists(table_name) {
        comp.open_stream(table_name)?.read_to_end(&mut table)?;
    } else {
        comp.open_stream(format!("/{table_name}"))?
            .read_to_end(&mut table)?;
    }

    let csw = read_u16_le(&word, 32)? as usize;
    let pos = 34usize
        .checked_add(csw.saturating_mul(2))
        .context("DOC FIB csw 越界")?;
    let cslw = read_u16_le(&word, pos)? as usize;
    let lw = pos.checked_add(2).context("DOC FIB lw 越界")?;
    let ccp = read_u32_le(&word, lw.checked_add(12).context("DOC ccp 越界")?)?;
    let pairs = lw
        .checked_add(cslw.saturating_mul(4))
        .and_then(|v| v.checked_add(2))
        .context("DOC FIB pairs 越界")?;

    let fc_clx = read_u32_le(&word, pairs.checked_add(33 * 8).context("DOC fcClx 越界")?)? as usize;
    let lcb_clx = read_u32_le(
        &word,
        pairs.checked_add(33 * 8 + 4).context("DOC lcbClx 越界")?,
    )? as usize;
    let clx_end = fc_clx.checked_add(lcb_clx).context("DOC CLX 长度溢出")?;
    if clx_end > table.len() {
        bail!("DOC CLX 文本表越界");
    }

    let clx = &table[fc_clx..clx_end];
    let mut at = 0usize;
    while at < clx.len() && clx[at] == 1 {
        let cb = read_u16_le(clx, at + 1)? as usize;
        at = at
            .checked_add(3)
            .and_then(|v| v.checked_add(cb))
            .context("DOC CLX Prc 越界")?;
    }
    if at >= clx.len() || clx[at] != 2 {
        bail!("无法读取旧 Word 文档的文本表");
    }

    let plc_len = read_u32_le(clx, at + 1)? as usize;
    let plc_start = at.checked_add(5).context("DOC PieceTable 起始越界")?;
    let plc_end = plc_start
        .checked_add(plc_len)
        .context("DOC PieceTable 结束越界")?;
    if plc_end > clx.len() || plc_len < 4 {
        bail!("DOC PieceTable 长度无效");
    }
    let plc = &clx[plc_start..plc_end];
    let n = ((plc_len - 4) / 12).min(200_000);

    const MAX_DOC_TEXT_BYTES: usize = 64 * 1024 * 1024;
    let mut out = String::new();
    for i in 0..n {
        if out.len() >= MAX_DOC_TEXT_BYTES {
            break;
        }
        let first = read_u32_le(plc, i * 4)?;
        let last = read_u32_le(plc, (i + 1) * 4)?;
        if first >= ccp {
            break;
        }
        let count = (last.min(ccp).saturating_sub(first)) as usize;
        let fc_raw = read_u32_le(plc, 4 * (n + 1) + i * 8 + 2)?;
        let compressed = (fc_raw & 0x4000_0000) != 0;
        let mut offset = (fc_raw & 0x3FFF_FFFF) as usize;
        if compressed {
            offset /= 2;
            let end = offset.saturating_add(count).min(word.len());
            if offset < end {
                let (cow, _, _) = WINDOWS_1252.decode(&word[offset..end]);
                out.push_str(&cow);
            }
        } else {
            let end = offset
                .saturating_add(count.saturating_mul(2))
                .min(word.len());
            if offset < end {
                let (cow, _, _) = UTF_16LE.decode(&word[offset..end]);
                out.push_str(&cow);
            }
        }
    }

    let cleaned: String = out
        .chars()
        .map(|c| match c {
            '\x07' => '\t',
            '\r' => '\n',
            _ => c,
        })
        .filter(|&c| {
            let cp = c as u32;
            cp >= 32 || matches!(c, '\n' | '\t')
        })
        .collect();

    if cleaned.trim().is_empty() {
        bail!("DOC 文档没有可读取的正文");
    }
    Ok(cleaned)
}

/// 纯 Rust 解析 EPUB（container.xml -> OPF manifest + spine -> 清洗 HTML + 可选解包资源）。
fn parse_epub_sections(path: &Path, assets_dir: Option<&Path>) -> Result<Vec<ReaderSection>> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).context("EPUB ZIP 结构损坏")?;

    // 1. 解析 META-INF/container.xml 找到 OPF 路径
    let mut container_xml = Vec::new();
    archive
        .by_name("META-INF/container.xml")
        .context("EPUB 缺少 META-INF/container.xml")?
        .read_to_end(&mut container_xml)?;
    let opf_path = parse_epub_rootfile(&container_xml)?;

    // 2. 解析 OPF 的 manifest 与 spine
    let mut opf_xml = Vec::new();
    archive
        .by_name(&opf_path)
        .with_context(|| format!("EPUB 缺少 OPF 文件: {opf_path}"))?
        .read_to_end(&mut opf_xml)?;
    let (manifest_items, spine_ids) = parse_epub_opf(&opf_xml)?;

    let opf_parent = posix_parent(&opf_path);

    // 3. 仅在阅读器模式下将 EPUB 内嵌图片/样式解包到安全缓存目录
    if let Some(assets_root) = assets_dir {
        fs::create_dir_all(assets_root)?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let Some(rel) = sanitize_relative_path(entry.name()) else {
                continue;
            };
            let dest = assets_root.join(&rel);
            if let Some(p) = dest.parent() {
                fs::create_dir_all(crate::manifest::to_long_path(p))?;
            }
            copy_reader_asset(&mut entry, &dest)?;
        }
    }

    // 4. 按 spine 顺序读取每个 XHTML 章节
    let mut sections = Vec::new();
    let mut source_sections = 0;
    for idref in spine_ids {
        let Some(href) = manifest_items.get(&idref) else {
            continue;
        };
        let href_decoded = percent_decode_simple(href);
        let full_rel = posix_join(&opf_parent, &href_decoded);
        let mut raw = Vec::new();
        let read_ok = match archive.by_name(&full_rel) {
            Ok(mut entry) => entry.read_to_end(&mut raw).is_ok(),
            Err(_) => false,
        };
        if !read_ok || raw.is_empty() {
            continue;
        }
        let (decoded, _) = match decode_text_smart(&raw, None) {
            Ok(v) => v,
            Err(_) => (
                String::from_utf8_lossy(&raw).into_owned(),
                TextEncoding::Utf8,
            ),
        };
        let rel_dir = posix_parent(&full_rel);
        let asset_prefix = if rel_dir.is_empty() {
            "assets/".to_string()
        } else {
            format!("assets/{rel_dir}/")
        };
        let (safe_html, text) = sanitize_and_extract_html(&decoded, &asset_prefix);
        if text.trim().is_empty() && !safe_html.contains("<img") {
            continue;
        }
        let heading = extract_first_html_heading(&safe_html)
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| format!("第 {} 节", source_sections + 1));
        source_sections += 1;
        let section = ReaderSection {
            continues_previous: false,
            source_path: Some(full_rel),
            title: heading,
            html: if assets_dir.is_some() {
                safe_html
            } else {
                String::new()
            },
            text,
        };
        if assets_dir.is_some() {
            sections.extend(split_html_section(section));
        } else {
            sections.push(section);
        }
    }

    Ok(sections)
}

fn parse_epub_rootfile(xml: &[u8]) -> Result<String> {
    let mut reader = XmlReader::from_reader(xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e))
                if local_name(e.name().as_ref()) == b"rootfile" =>
            {
                for attr in e.attributes().flatten() {
                    if local_name(attr.key.as_ref()) == b"full-path" {
                        return Ok(attr.unescape_value()?.into_owned());
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => bail!("EPUB container.xml 解析失败: {e}"),
            _ => {}
        }
        buf.clear();
    }
    bail!("EPUB container.xml 未找到 rootfile")
}

fn parse_epub_opf(xml: &[u8]) -> Result<(HashMap<String, String>, Vec<String>)> {
    let mut reader = XmlReader::from_reader(xml);
    let mut buf = Vec::new();
    let mut manifest = HashMap::new();
    let mut spine = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                b"item" => {
                    let mut id = None;
                    let mut href = None;
                    for attr in e.attributes().flatten() {
                        match local_name(attr.key.as_ref()) {
                            b"id" => id = attr.unescape_value().ok().map(|v| v.into_owned()),
                            b"href" => href = attr.unescape_value().ok().map(|v| v.into_owned()),
                            _ => {}
                        }
                    }
                    if let (Some(id), Some(href)) = (id, href) {
                        manifest.insert(id, href);
                    }
                }
                b"itemref" => {
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == b"idref" {
                            if let Ok(v) = attr.unescape_value() {
                                spine.push(v.into_owned());
                            }
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => bail!("EPUB OPF 解析失败: {e}"),
            _ => {}
        }
        buf.clear();
    }
    Ok((manifest, spine))
}

/// 解析 FictionBook 2 (`.fb2`) XML 正文。
fn extract_fb2_text(xml: &str) -> Result<String> {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut in_body = false;
    let mut in_p = false;
    let mut cur = String::new();
    let mut out = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                b"body" => in_body = true,
                b"p" | b"v" | b"subtitle" if in_body => {
                    in_p = true;
                    cur.clear();
                }
                _ => {}
            },
            Ok(Event::Text(e)) if in_body && in_p => {
                if let Ok(t) = e.unescape() {
                    cur.push_str(&t);
                }
            }
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                b"body" => in_body = false,
                b"p" | b"v" | b"subtitle" if in_p => {
                    if !cur.trim().is_empty() {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(cur.trim());
                    }
                    cur.clear();
                    in_p = false;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => bail!("FB2 XML 解析失败: {e}"),
            _ => {}
        }
        buf.clear();
    }

    if out.trim().is_empty() {
        bail!("FB2 文档没有可读取的正文");
    }
    Ok(out)
}

/// 纯 Rust 解析 PDF 文本层（加密、超大或纯扫描 PDF 优雅降级，并隔离底层解析器异常）。
fn extract_pdf_text(path: &Path) -> Result<String> {
    const MAX_PDF_INDEX_BYTES: u64 = 50 * 1024 * 1024;
    if fs::metadata(path).map(|m| m.len()).unwrap_or(0) > MAX_PDF_INDEX_BYTES {
        return Ok(String::new());
    }
    let path_buf = path.to_path_buf();
    let res = std::panic::catch_unwind(move || -> Result<String> {
        let doc = lopdf::Document::load(&path_buf)?;
        if doc.is_encrypted() {
            return Ok(String::new());
        }
        let pages = doc.get_pages();
        let mut page_nums: Vec<u32> = pages.keys().copied().collect();
        page_nums.sort_unstable();

        let mut out = String::new();
        for p in page_nums {
            if out.len() >= 32 * 1024 * 1024 {
                break;
            }
            if let Ok(t) = doc.extract_text(&[p]) {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(trimmed);
                }
            }
        }
        Ok(out)
    });
    match res {
        Ok(inner) => inner,
        Err(_) => Ok(String::new()),
    }
}

/// Markdown 转 HTML（纯 Rust `pulldown-cmark`）。
fn markdown_to_html(md: &str) -> String {
    let mut opts = MdOptions::empty();
    opts.insert(MdOptions::ENABLE_TABLES);
    opts.insert(MdOptions::ENABLE_STRIKETHROUGH);
    let parser = MdParser::new_ext(md, opts);
    let mut out = String::new();
    md_html::push_html(&mut out, parser);
    out
}

/// 纯 Rust RTF 解析器：跳过字体表/颜色表/样式表/图片分组，支持 `\uN` Unicode 与 `\'xx` GB18030/CP1252 转义。
pub fn rtf_to_plain_text(raw: &[u8]) -> String {
    #[derive(Clone, Copy)]
    struct RtfGroup {
        uc: usize,
        skip: bool,
        codepage: i32,
    }

    let initial = RtfGroup {
        uc: 1,
        skip: false,
        codepage: 0,
    };
    let mut stack = vec![initial];
    let mut out = Vec::<u16>::new();
    let mut hex_buf: Vec<u8> = Vec::new();
    let mut i = 0usize;
    let len = raw.len();

    let flush_hex = |hex_buf: &mut Vec<u8>, out: &mut Vec<u16>, group: RtfGroup| {
        if !hex_buf.is_empty() {
            if !group.skip {
                let encoding = match group.codepage {
                    1252 => WINDOWS_1252,
                    950 => BIG5,
                    65001 => encoding_rs::UTF_8,
                    _ => GB18030,
                };
                let (mut cow, _, errors) = encoding.decode(hex_buf);
                if group.codepage == 0 && errors {
                    cow = WINDOWS_1252.decode(hex_buf).0;
                }
                out.extend(cow.encode_utf16());
            }
            hex_buf.clear();
        }
    };

    while i < len {
        let b = raw[i];
        let cur = *stack.last().unwrap_or(&initial);
        match b {
            b'{' => {
                flush_hex(&mut hex_buf, &mut out, cur);
                stack.push(cur);
                i += 1;
            }
            b'}' => {
                flush_hex(&mut hex_buf, &mut out, cur);
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= len {
                    break;
                }
                let next = raw[i];
                match next {
                    b'\\' | b'{' | b'}' => {
                        flush_hex(&mut hex_buf, &mut out, cur);
                        if !cur.skip {
                            out.push(next as u16);
                        }
                        i += 1;
                    }
                    b'*' => {
                        flush_hex(&mut hex_buf, &mut out, cur);
                        if let Some(top) = stack.last_mut() {
                            top.skip = true;
                        }
                        i += 1;
                    }
                    b'\'' => {
                        if i + 2 < len {
                            if let (Some(h1), Some(h2)) = (hex_val(raw[i + 1]), hex_val(raw[i + 2]))
                            {
                                hex_buf.push((h1 << 4) | h2);
                                i += 3;
                                continue;
                            }
                        }
                        i += 1;
                    }
                    b'~' => {
                        flush_hex(&mut hex_buf, &mut out, cur);
                        if !cur.skip {
                            out.push(b' ' as u16);
                        }
                        i += 1;
                    }
                    b'\r' | b'\n' => {
                        flush_hex(&mut hex_buf, &mut out, cur);
                        if !cur.skip {
                            out.push(b'\n' as u16);
                        }
                        i += 1;
                    }
                    c if c.is_ascii_alphabetic() => {
                        let start = i;
                        while i < len && raw[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &raw[start..i];
                        let neg = if i < len && raw[i] == b'-' {
                            i += 1;
                            true
                        } else {
                            false
                        };
                        let num_start = i;
                        while i < len && raw[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param: Option<i32> = if i > num_start {
                            std::str::from_utf8(&raw[num_start..i])
                                .ok()
                                .and_then(|s| s.parse::<i32>().ok())
                                .map(|n| if neg { -n } else { n })
                        } else {
                            None
                        };
                        if i < len && raw[i] == b' ' {
                            i += 1;
                        }

                        if word != b"u" {
                            flush_hex(&mut hex_buf, &mut out, cur);
                        }

                        match word {
                            b"fonttbl" | b"colortbl" | b"stylesheet" | b"info" | b"pict"
                            | b"object" | b"header" | b"footer" | b"headerl" | b"headerr"
                            | b"footerl" | b"footerr" | b"listtable" | b"listoverridetable"
                            | b"fldinst" => {
                                if let Some(top) = stack.last_mut() {
                                    top.skip = true;
                                }
                            }
                            b"par" | b"line" => {
                                if !cur.skip {
                                    out.push(b'\n' as u16);
                                }
                            }
                            b"tab" => {
                                if !cur.skip {
                                    out.push(b'\t' as u16);
                                }
                            }
                            b"uc" => {
                                if let (Some(n), Some(top)) = (param, stack.last_mut()) {
                                    top.uc = n.max(0) as usize;
                                }
                            }
                            b"ansicpg" => {
                                if let (Some(codepage), Some(top)) = (param, stack.last_mut()) {
                                    top.codepage = codepage;
                                }
                            }
                            b"u" => {
                                flush_hex(&mut hex_buf, &mut out, cur);
                                if let Some(n) = param {
                                    if !cur.skip {
                                        if n > u16::MAX as i32 {
                                            if let Some(ch) = char::from_u32(n as u32) {
                                                out.extend(
                                                    ch.encode_utf16(&mut [0; 2]).iter().copied(),
                                                );
                                            }
                                        } else {
                                            out.push(n as u16);
                                        }
                                    }
                                    // 跳过紧随的 `uc` 个回退字符（如 `?` 或 `\'xx`）
                                    for _ in 0..cur.uc {
                                        if i >= len || raw[i] == b'{' || raw[i] == b'}' {
                                            break;
                                        }
                                        if raw[i] == b'\\' {
                                            if i + 3 < len && raw[i + 1] == b'\'' {
                                                i += 4;
                                            } else if i + 1 < len
                                                && matches!(raw[i + 1], b'\\' | b'{' | b'}' | b'~')
                                            {
                                                i += 2;
                                            } else {
                                                break;
                                            }
                                        } else {
                                            i += 1;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            _ => {
                if !cur.skip {
                    if b < 0x80 {
                        flush_hex(&mut hex_buf, &mut out, cur);
                        out.push(b as u16);
                    } else {
                        hex_buf.push(b);
                    }
                }
                i += 1;
            }
        }
    }
    flush_hex(&mut hex_buf, &mut out, initial);
    String::from_utf16_lossy(&out)
}

/// 清洗 HTML（移除脚本/样式/危险属性/外链，重写 EPUB 相对资源路径）并同步提取纯文本。
pub fn sanitize_and_extract_html(markup: &str, asset_prefix: &str) -> (String, String) {
    // 若包含 <body>，优先仅提取 <body> 内部内容
    let slice = extract_body_inner(markup);
    let bytes = slice.as_bytes();
    let mut safe_html = String::with_capacity(slice.len());
    let mut plain_text = String::with_capacity(slice.len() / 2);

    let mut i = 0usize;
    let mut skip_depth = 0usize;
    let mut skip_tag = String::new();

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // HTML 注释 <!-- ... -->
            if bytes[i..].starts_with(b"<!--") {
                if let Some(end) = memchr::memmem::find(&bytes[i + 4..], b"-->") {
                    i += 4 + end + 3;
                    continue;
                }
                break;
            }
            let Some(gt_rel) = html_tag_end(&bytes[i..]) else {
                break;
            };
            let tag_raw = &slice[i + 1..i + gt_rel];
            i += gt_rel + 1;

            let trimmed = tag_raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('?') {
                continue;
            }

            let is_closing = trimmed.starts_with('/');
            let self_closing = trimmed.ends_with('/');
            let body = trimmed.trim_start_matches('/').trim_end_matches('/').trim();

            let name_end = body
                .find(|c: char| c.is_whitespace() || c == '/')
                .unwrap_or(body.len());
            let tag_name = body[..name_end].to_ascii_lowercase();
            let attrs_str = body[name_end..].trim();

            if skip_depth > 0 {
                if is_closing && tag_name == skip_tag {
                    skip_depth -= 1;
                } else if !is_closing && !self_closing && tag_name == skip_tag {
                    skip_depth += 1;
                }
                continue;
            }

            if matches!(
                tag_name.as_str(),
                "script" | "style" | "iframe" | "object" | "embed" | "form" | "head" | "title"
            ) {
                if !is_closing && !self_closing {
                    skip_depth = 1;
                    skip_tag = tag_name;
                }
                continue;
            }

            if matches!(tag_name.as_str(), "link" | "meta" | "base") {
                continue;
            }

            // 块级标签在纯文本中产生换行
            if matches!(
                tag_name.as_str(),
                "p" | "div"
                    | "br"
                    | "li"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "tr"
                    | "blockquote"
            ) && !plain_text.ends_with('\n')
                && !plain_text.is_empty()
            {
                plain_text.push('\n');
            }

            if is_closing {
                safe_html.push_str("</");
                safe_html.push_str(&tag_name);
                safe_html.push('>');
            } else {
                safe_html.push('<');
                safe_html.push_str(&tag_name);
                if !attrs_str.is_empty() {
                    write_sanitized_attrs(&mut safe_html, attrs_str, asset_prefix);
                }
                if self_closing || matches!(tag_name.as_str(), "br" | "hr" | "img") {
                    safe_html.push_str("/>");
                } else {
                    safe_html.push('>');
                }
            }
        } else {
            let next_lt = memchr::memchr(b'<', &bytes[i..])
                .map(|p| i + p)
                .unwrap_or(bytes.len());
            let text_chunk = &slice[i..next_lt];
            i = next_lt;
            if skip_depth == 0 {
                safe_html.push_str(text_chunk);
                let decoded = decode_html_entities(text_chunk);
                plain_text.push_str(&decoded);
            }
        }
    }

    let clean_text = plain_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    (safe_html, clean_text)
}

fn write_sanitized_attrs(out: &mut String, attrs_str: &str, asset_prefix: &str) {
    let bytes = attrs_str.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let k_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = attrs_str[k_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let v = &attrs_str[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(v)
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                Some(&attrs_str[v_start..i])
            }
        } else {
            None
        };

        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
            || key.starts_with("on")
            || matches!(key.as_str(), "srcdoc" | "formaction")
        {
            continue;
        }

        let decoded_value = val.map(decode_html_entities);
        let val = decoded_value.as_deref();

        if matches!(key.as_str(), "href" | "src" | "xlink:href") {
            let v = val.unwrap_or("").trim();
            let low: String = v
                .chars()
                .filter(|c| !c.is_ascii_control() && *c != ' ')
                .collect::<String>()
                .to_ascii_lowercase();
            if low.starts_with("javascript:")
                || low.starts_with("http://")
                || low.starts_with("https://")
                || low.starts_with("//")
                || low.starts_with("file:")
                || low.starts_with("vbscript:")
            {
                if key == "src" {
                    continue;
                }
                out.push(' ');
                out.push_str(&key);
                out.push_str("=\"#\"");
                continue;
            }
            if !asset_prefix.is_empty()
                && !v.is_empty()
                && !v.starts_with('#')
                && !v.starts_with("data:")
            {
                out.push(' ');
                out.push_str(&key);
                out.push_str("=\"");
                let normalized = posix_join(
                    asset_prefix.trim_end_matches('/'),
                    v.trim_start_matches("./"),
                );
                push_html_escaped(out, &normalized);
                out.push('"');
                continue;
            }
        }

        if let Some(v) = val {
            out.push(' ');
            out.push_str(&key);
            out.push_str("=\"");
            push_html_escaped(out, v);
            out.push('"');
        }
    }
}

fn html_tag_end(bytes: &[u8]) -> Option<usize> {
    let mut quote = None;
    for (index, &byte) in bytes.iter().enumerate() {
        match (quote, byte) {
            (Some(current), byte) if byte == current => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'>') => return Some(index),
            _ => {}
        }
    }
    None
}

// Split only oversized rich-text chapters. Closing/reopening the active tags
// keeps inline formatting, images, identifiers and EPUB source paths intact.
fn split_html_section(mut section: ReaderSection) -> Vec<ReaderSection> {
    if section.text.chars().count() <= MAX_SECTION_CHARS {
        section.html = wrap_sentence_spans(&section.html);
        return vec![section];
    }
    let mut pieces = Vec::new();
    let mut stack: Vec<(&str, &str)> = Vec::new();
    let mut buffer = String::new();
    let mut chars = 0usize;
    let mut joined = section.continues_previous;
    let finish = |buffer: &mut String,
                  stack: &[(&str, &str)],
                  pieces: &mut Vec<ReaderSection>,
                  joined: bool| {
        for (name, _) in stack.iter().rev() {
            buffer.push_str("</");
            buffer.push_str(name);
            buffer.push('>');
        }
        let html = std::mem::take(buffer);
        let (_, text) = sanitize_and_extract_html(&html, "");
        pieces.push(ReaderSection {
            continues_previous: joined,
            title: if pieces.is_empty() {
                section.title.clone()
            } else {
                format!("{} · 续", section.title)
            },
            source_path: section.source_path.clone(),
            html: wrap_sentence_spans(&html),
            text,
        });
        for (_, tag) in stack {
            buffer.push_str(tag);
        }
    };
    let mut rest = section.html.as_str();
    while !rest.is_empty() {
        if rest.starts_with('<') {
            let Some(end) = html_tag_end(rest.as_bytes()) else {
                break;
            };
            let tag = &rest[..=end];
            let inner = tag[1..tag.len() - 1].trim();
            let closing = inner.starts_with('/');
            let name = inner
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("");
            if !closing && chars >= MAX_SECTION_CHARS {
                finish(&mut buffer, &stack, &mut pieces, joined);
                joined = stack.iter().any(|(name, _)| {
                    matches!(
                        *name,
                        "p" | "li" | "td" | "dd" | "dt" | "h1" | "h2" | "h3" | "h4"
                    )
                });
                chars = 0;
            }
            buffer.push_str(tag);
            if closing {
                if let Some(index) = stack.iter().rposition(|(open, _)| *open == name) {
                    stack.truncate(index);
                }
            } else if !inner.ends_with('/')
                && !matches!(
                    name,
                    "area"
                        | "base"
                        | "br"
                        | "col"
                        | "embed"
                        | "hr"
                        | "img"
                        | "input"
                        | "link"
                        | "meta"
                        | "param"
                        | "source"
                        | "track"
                        | "wbr"
                )
            {
                stack.push((name, tag));
            }
            rest = &rest[end + 1..];
            continue;
        }
        let text_end = rest.find('<').unwrap_or(rest.len());
        let mut text = &rest[..text_end];
        while !text.is_empty() {
            if chars >= MAX_SECTION_CHARS {
                finish(&mut buffer, &stack, &mut pieces, joined);
                joined = true;
                chars = 0;
            }
            let mut end = text
                .char_indices()
                .nth(MAX_SECTION_CHARS - chars)
                .map(|(i, _)| i)
                .unwrap_or(text.len());
            if end < text.len() {
                if let Some(amp) = text[..end].rfind('&') {
                    if !text[amp..end].contains(';')
                        && text.as_bytes()[amp..].iter().take(14).any(|&b| b == b';')
                    {
                        end = amp;
                    }
                }
            }
            if end == 0 {
                finish(&mut buffer, &stack, &mut pieces, joined);
                joined = true;
                chars = 0;
                continue;
            }
            buffer.push_str(&text[..end]);
            chars += text[..end].chars().count();
            text = &text[end..];
        }
        rest = &rest[text_end..];
    }
    if !buffer.is_empty() || pieces.is_empty() {
        finish(&mut buffer, &stack, &mut pieces, joined);
    }
    pieces
}

/// 为安全 HTML 中的 `<p>`/`<h1>`-`<h4>`/`<li>`/`<blockquote>` 块包裹 `<span class="s" data-s="i">`，
/// 兼容语阅书页句级定位与书签锚点。
fn wrap_sentence_spans(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 256);
    let mut rest = html;
    let mut idx = 0usize;

    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after_lt = &rest[lt..];
        let Some(gt) = after_lt.find('>') else {
            out.push_str(after_lt);
            return out;
        };
        let open_tag = &after_lt[..=gt];
        let inner_tag = open_tag[1..open_tag.len() - 1].trim();
        let tag_name = inner_tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();

        if matches!(
            tag_name.as_str(),
            "p" | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "li"
                | "blockquote"
                | "td"
                | "dd"
                | "dt"
                | "figcaption"
        ) && !inner_tag.starts_with('/')
            && !inner_tag.ends_with('/')
        {
            let close_pat = format!("</{tag_name}>");
            let content_start = &after_lt[gt + 1..];
            if let Some(close_pos) = find_ascii_ci(content_start, &close_pat) {
                let inner = &content_start[..close_pos];
                if !inner.contains("<span class=\"s\"") && !inner.contains("<p") {
                    out.push_str(open_tag);
                    out.push_str(&format!("<span class=\"s\" data-s=\"{idx}\">"));
                    out.push_str(inner);
                    out.push_str("</span>");
                    out.push_str(&content_start[close_pos..close_pos + close_pat.len()]);
                    idx += 1;
                    rest = &content_start[close_pos + close_pat.len()..];
                    continue;
                }
            }
        }

        out.push_str(open_tag);
        rest = &after_lt[gt + 1..];
    }
    out.push_str(rest);
    out
}

fn extract_body_inner(markup: &str) -> &str {
    if let Some(start) = find_ascii_ci(markup, "<body") {
        if let Some(gt) = markup[start..].find('>') {
            let after = &markup[start + gt + 1..];
            if let Some(end) = find_ascii_ci(after, "</body>") {
                return &after[..end];
            }
            return after;
        }
    }
    markup
}

fn extract_first_html_heading(safe_html: &str) -> Option<String> {
    for tag in ["h1", "h2", "h3"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        if let Some(pos) = find_ascii_ci(safe_html, &open) {
            if let Some(gt) = safe_html[pos..].find('>') {
                let after = &safe_html[pos + gt + 1..];
                if let Some(end) = find_ascii_ci(after, &close) {
                    let (_, text) = sanitize_and_extract_html(&after[..end], "");
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.chars().take(60).collect());
                    }
                }
            }
        }
    }
    None
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.as_bytes().iter().take(13).position(|&b| b == b';') {
            if semi <= 12 {
                let entity = &after[..semi];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "emsp" => Some('\u{3000}'),
                    "mdash" => Some('—'),
                    "hellip" => Some('…'),
                    "ldquo" => Some('“'),
                    "rdquo" => Some('”'),
                    "lsquo" => Some('‘'),
                    "rsquo" => Some('’'),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    rest = &after[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

pub fn push_html_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}

fn join_section_texts(sections: &[ReaderSection]) -> String {
    let mut out = String::new();
    for s in sections {
        if !s.text.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&s.text);
        }
    }
    out
}

fn local_name(name: &[u8]) -> &[u8] {
    match memchr::memrchr(b':', name) {
        Some(pos) => &name[pos + 1..],
        None => name,
    }
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16> {
    if off + 2 > buf.len() {
        bail!("binary read_u16_le out of bounds");
    }
    Ok(u16::from_le_bytes([buf[off], buf[off + 1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32> {
    if off + 4 > buf.len() {
        bail!("binary read_u32_le out of bounds");
    }
    Ok(u32::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
    ]))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn trim_ascii_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if b.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    s
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    hb.windows(nb.len())
        .position(|w| w.eq_ignore_ascii_case(nb))
}

fn posix_parent(p: &str) -> String {
    match p.rfind('/') {
        Some(idx) => p[..idx].to_string(),
        None => String::new(),
    }
}

fn posix_join(base: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in base.split('/').chain(rel.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn percent_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sanitize_relative_path(raw: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in Path::new(&raw.replace('\\', "/")).components() {
        match comp {
            Component::Normal(seg) => {
                let name = seg.to_str()?;
                let stem = name.split('.').next()?.to_ascii_uppercase();
                if name.contains(':')
                    || name.ends_with('.')
                    || name.ends_with(' ')
                    || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || (stem.len() == 4
                        && (stem.starts_with("COM") || stem.starts_with("LPT"))
                        && matches!(stem.as_bytes()[3], b'1'..=b'9'))
                {
                    return None;
                }
                out.push(seg);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 仅检查 `Read + Seek` 接口编译保留（供外部流式复用）。
#[allow(dead_code)]
fn _assert_seekable<R: Read + Seek>(_r: &R) {}
