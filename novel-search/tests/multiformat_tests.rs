use encoding_rs::{BIG5, GB18030};
use novel_search::{
    extract_for_reader, extract_zip_member, list_zip_members, BookFormat, NovelSearchEngine,
};
use roaring::RoaringBitmap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

static MF_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempEnv {
    root: PathBuf,
    lib_dir: PathBuf,
    index_dir: PathBuf,
    cache_dir: PathBuf,
}

impl TempEnv {
    fn new(tag: &str) -> Self {
        let seq = MF_SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "novel_mf_test_{}_{}_{}_{}",
            tag,
            std::process::id(),
            seq,
            stamp
        ));
        let lib_dir = root.join("library");
        let index_dir = root.join("index");
        let cache_dir = root.join("cache");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&index_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        Self {
            root,
            lib_dir,
            index_dir,
            cache_dir,
        }
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn build_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for &(name, data) in entries {
        zip.start_file(name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn test_multiformat_index_search_and_reader() {
    let env = TempEnv::new("all_formats");

    // 1. EPUB
    build_zip(
        &env.lib_dir.join("仙侠电子书.epub"),
        &[
            (
                "META-INF/container.xml",
                br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf"><manifest><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch1"/></spine></package>"#,
            ),
            (
                "OEBPS/ch1.xhtml",
                "<html><body><h1>第一章 灵剑出鞘</h1><script>alert(1)</script><p>主角在EPUB秘境中拾得太虚古剑。</p></body></html>".as_bytes(),
            ),
        ],
    );

    // 2. DOCX
    build_zip(
        &env.lib_dir.join("都市文档.docx"),
        &[(
            "word/document.xml",
            "<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>第一章 霓虹雨夜</w:t></w:r></w:p><w:p><w:r><w:t>他在DOCX档案中发现了星际航道坐标。</w:t></w:r></w:p></w:body></w:document>".as_bytes(),
        )],
    );

    // 3. ODT
    build_zip(
        &env.lib_dir.join("开放文档.odt"),
        &[(
            "content.xml",
            "<?xml version=\"1.0\"?><office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"><office:body><office:text><text:p>第一章 开源秘录</text:p><text:p>ODT卷轴记录着苍穹星图。</text:p></office:text></office:body></office:document-content>".as_bytes(),
        )],
    );

    // 4. HTML
    fs::write(
        env.lib_dir.join("网页小说.html"),
        "<!DOCTYPE html><html><head><style>body{color:red}</style></head><body><h2>第一章 沧海行</h2><p>HTML孤舟驶入迷雾海域。</p></body></html>",
    )
    .unwrap();

    // 5. Markdown
    fs::write(
        env.lib_dir.join("轻小说.md"),
        "# 第一章 异界咖啡馆\n\nMarkdown少女端出一杯**星辰拿铁**。\n",
    )
    .unwrap();

    // 6. RTF (含 \u Unicode 与 \'xx GB18030 转义)
    let (gb_bytes, _, _) = GB18030.encode("秘宝");
    let rtf_content = format!(
        r"{{\rtf1\ansi{{\fonttbl{{\f0 SimSun;}}}}\uc1\u31532?\u19968?\u31456? \u21476?\u22675?\par RTF\u38472?\u26426?\'{:02x}\'{:02x} \par}}",
        gb_bytes[0], gb_bytes[1]
    );
    fs::write(env.lib_dir.join("旧稿.rtf"), rtf_content.as_bytes()).unwrap();

    // 7. FB2
    fs::write(
        env.lib_dir.join("俄式电子书.fb2"),
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><FictionBook><body><section><p>第一章 寒冬城堡</p><p>FB2古堡藏有龙焰圣杯。</p></section></body></FictionBook>",
    )
    .unwrap();

    // 8. ZIP 书包
    build_zip(
        &env.lib_dir.join("合集书包.zip"),
        &[(
            "卷一/隐藏番外.txt",
            "第一章 番外\n压缩包内的番外秘闻。\n".as_bytes(),
        )],
    );

    let (engine, report) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(report.total_files_seen, 8);
    assert_eq!(report.rescanned_books, 8);

    // 验证各格式均已被统一索引并可毫秒级搜索
    for (kw, expected_file) in [
        ("太虚古剑", "仙侠电子书.epub"),
        ("星际航道坐标", "都市文档.docx"),
        ("苍穹星图", "开放文档.odt"),
        ("迷雾海域", "网页小说.html"),
        ("星辰拿铁", "轻小说.md"),
        ("古墓", "旧稿.rtf"),
        ("龙焰圣杯", "俄式电子书.fb2"),
    ] {
        let res = engine.search(kw, 0, 10).unwrap();
        assert_eq!(res.hits.len(), 1, "failed to find keyword {kw}");
        assert_eq!(res.hits[0].relative_path, expected_file);
    }

    // 验证 EPUB 阅读器解析：脚本已剔除，句级锚点 data-s 已注入
    let epub_book = extract_for_reader(
        &env.lib_dir.join("仙侠电子书.epub"),
        Some(&env.cache_dir.join("epub_assets")),
        None,
    )
    .unwrap();
    assert_eq!(epub_book.format, BookFormat::Epub);
    assert_eq!(epub_book.sections.len(), 1);
    assert_eq!(epub_book.sections[0].title, "第一章 灵剑出鞘");
    assert!(!epub_book.sections[0].html.contains("<script"));
    assert!(epub_book.sections[0].html.contains("data-s=\"0\""));

    // 验证 ZIP 零 7-Zip 成员列出与安全解压
    let members = list_zip_members(&env.lib_dir.join("合集书包.zip")).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].name, "卷一/隐藏番外.txt");
    let extracted = extract_zip_member(
        &env.lib_dir.join("合集书包.zip"),
        &members[0].name,
        &env.cache_dir.join("zip_out"),
    )
    .unwrap();
    assert!(fs::read_to_string(extracted).unwrap().contains("番外秘闻"));
}

#[test]
fn test_complex_encodings_pseudo_extension_and_filtered_search() {
    let env = TempEnv::new("encodings");

    // 1. UTF-16 LE (BOM)
    let utf16_text = "第一章 宽字符传奇\n这是UTF16编码的霜华古剑。\n";
    let mut utf16_bytes = vec![0xFF, 0xFE];
    for u in utf16_text.encode_utf16() {
        utf16_bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(env.lib_dir.join("utf16_book.txt"), &utf16_bytes).unwrap();

    // 2. Big5 繁体小说
    let (big5_bytes, _, _) = BIG5.encode("第一章 繁體江湖\n少俠手執龍泉寶劍傲視群雄。\n");
    fs::write(env.lib_dir.join("big5_book.txt"), big5_bytes.as_ref()).unwrap();

    // 3. UTF-8 与 GBK 混编 + 偶发脏控制字节 \x01
    let mut mixed = Vec::new();
    mixed.extend_from_slice("第一章 混编旧文\n".as_bytes());
    let (gb_line, _, _) = GB18030.encode("第二行是GBK编码的碧血照丹青。\n");
    mixed.extend_from_slice(gb_line.as_ref());
    mixed.push(0x01);
    mixed.extend_from_slice("第三行又切回UTF8正文。\n".as_bytes());
    fs::write(env.lib_dir.join("mixed_book.txt"), &mixed).unwrap();

    // 4. 伪扩展名：后缀为 .pdf 但实际是纯文本
    fs::write(
        env.lib_dir.join("伪装文本.pdf"),
        "第一章 伪装者\n这份文件后缀是PDF但其实装着纯文本天雷秘诀。\n",
    )
    .unwrap();

    let (engine, report) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(report.rescanned_books, 4);

    // 验证伪扩展名被正确识别为 txt
    let manifest = engine.manifest_snapshot();
    let pseudo = manifest
        .books
        .iter()
        .find(|b| b.relative_path == "伪装文本.pdf")
        .unwrap();
    assert_eq!(pseudo.format, "txt");

    // 验证全部复杂编码均可搜出
    assert_eq!(engine.search("霜华古剑", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("龍泉寶劍", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("碧血照丹青", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("天雷秘诀", 0, 10).unwrap().hits.len(), 1);

    // 验证 RoaringBitmap 预过滤检索（仅允许伪装文本.pdf 的 book_id）
    let mut allowed = RoaringBitmap::new();
    allowed.insert(pseudo.book_id);
    assert_eq!(
        engine
            .search_filtered("天雷秘诀", 0, 10, Some(&allowed))
            .unwrap()
            .hits
            .len(),
        1
    );
    assert_eq!(
        engine
            .search_filtered("霜华古剑", 0, 10, Some(&allowed))
            .unwrap()
            .hits
            .len(),
        0
    );
}

#[test]
fn html_attributes_preserve_entities_and_quoted_brackets_without_active_links() {
    let markup = r#"<p title="a > b">正文</p><img src="photo &amp; moon.svg"><a href="java&#x73;cript:alert(1)">脚注</a>"#;
    let (html, text) = novel_search::format::sanitize_and_extract_html(markup, "assets/");
    assert!(html.contains("title=\"a &gt; b\""), "{html}");
    assert!(
        html.contains("src=\"assets/photo &amp; moon.svg\""),
        "{html}"
    );
    assert!(!html.contains("&amp;amp;"));
    assert!(html.contains("href=\"#\""), "{html}");
    assert_eq!(text, "正文\n脚注");
}

#[test]
fn zip_members_with_windows_drive_stream_or_alias_components_are_rejected() {
    let env = TempEnv::new("windows_zip_paths");
    let archive = env.lib_dir.join("unsafe.zip");
    let entries = [
        "safe/C:/escape.txt",
        "safe/book.txt:stream.txt",
        "safe/.. /escape.txt",
        "safe/../escape.txt",
    ];
    let payload: Vec<_> = entries
        .iter()
        .map(|name| (*name, b"unsafe".as_slice()))
        .collect();
    build_zip(&archive, &payload);
    for member in entries {
        assert!(
            extract_zip_member(&archive, member, &env.cache_dir).is_err(),
            "accepted {member}"
        );
    }
    assert!(list_zip_members(&archive).unwrap().is_empty());
}

#[test]
fn failed_zip_crc_does_not_truncate_an_existing_extracted_book() {
    use std::io::{Seek, SeekFrom};
    let env = TempEnv::new("zip_crc_failure");
    let archive = env.lib_dir.join("corrupt.zip");
    let mut zip = ZipWriter::new(File::create(&archive).unwrap());
    zip.start_file(
        "book.txt",
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    zip.write_all(b"new book contents").unwrap();
    zip.finish().unwrap();
    let offset = zip::ZipArchive::new(File::open(&archive).unwrap())
        .unwrap()
        .by_name("book.txt")
        .unwrap()
        .data_start();
    let mut file = fs::OpenOptions::new().write(true).open(&archive).unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(b"X").unwrap();
    drop(file);
    let destination = env.cache_dir.join("book.txt");
    fs::write(&destination, "已成功提取的旧内容").unwrap();
    assert!(extract_zip_member(&archive, "book.txt", &env.cache_dir).is_err());
    assert_eq!(
        fs::read_to_string(&destination).unwrap(),
        "已成功提取的旧内容"
    );
}

#[test]
fn many_literal_ampersands_are_preserved_by_the_html_reader() {
    let text = "&正文🌙".repeat(200_000);
    let (_, decoded) =
        novel_search::format::sanitize_and_extract_html(&format!("<p>{text}</p>"), "");
    assert!(
        decoded == text,
        "literal ampersands must not be lost or treated as unbounded entities"
    );
}

#[test]
fn long_html_and_markdown_are_split_without_flattening_formatting_or_images() {
    let env = TempEnv::new("long_rich_text");
    let body = "长段落🌙&amp;正文".repeat(15_000);
    let html = env.lib_dir.join("long.html");
    fs::write(&html, format!("<div><h2>第一章</h2><p><em>{body}</em></p><p id=\"last\"><img src=\"photo.svg\"/>最后一句</p></div>")).unwrap();
    let book = extract_for_reader(&html, Some(&env.cache_dir), None).unwrap();
    assert!(book.sections.len() > 1);
    assert!(book
        .sections
        .iter()
        .all(|s| s.text.chars().count() <= 45_000));
    assert!(book.sections.iter().all(|s| s.html.contains("<div>")));
    assert!(book
        .sections
        .iter()
        .filter(|s| s.text.contains("长段落"))
        .all(|s| s.html.contains("<em>")));
    assert!(book
        .sections
        .last()
        .unwrap()
        .html
        .contains("src=\"photo.svg\""));
    assert!(book.sections.last().unwrap().html.contains("id=\"last\""));
    let decoded: String = book
        .sections
        .iter()
        .map(|s| s.text.replace('\n', ""))
        .collect();
    assert!(decoded == format!("第一章{}最后一句", "长段落🌙&正文".repeat(15_000)));
    let md = env.lib_dir.join("long.md");
    fs::write(
        &md,
        format!(
            "# 第一章\n\n**{}**\n\n最后一句",
            "长段落🌙正文".repeat(20_000)
        ),
    )
    .unwrap();
    let book = extract_for_reader(&md, Some(&env.cache_dir), None).unwrap();
    assert!(book.sections.len() > 1);
    assert!(book
        .sections
        .iter()
        .filter(|s| s.text.contains("长段落"))
        .all(|s| s.html.contains("<strong>")));
    assert!(book.sections.last().unwrap().text.contains("最后一句"));
}

#[test]
fn a_picture_after_an_exact_rich_text_split_is_not_dropped() {
    let env = TempEnv::new("rich_trailing_picture");
    let path = env.lib_dir.join("picture.html");
    fs::write(
        &path,
        format!(
            "<p>{}</p><img id=\"last\" src=\"last.svg\"/>",
            "甲".repeat(90_000)
        ),
    )
    .unwrap();
    let book = extract_for_reader(&path, Some(&env.cache_dir), None).unwrap();
    assert!(book.sections.last().unwrap().html.contains("last.svg"));
    assert_eq!(
        book.sections
            .iter()
            .map(|s| s.text.chars().count())
            .sum::<usize>(),
        90_000
    );
}

#[test]
fn rtf_preserves_utf16_surrogates_and_declared_ansi_codepages() {
    use novel_search::format::rtf_to_plain_text;
    assert_eq!(
        rtf_to_plain_text(br"{\rtf1\ansi\uc1\u-10179?\u-8704?}"),
        "😀"
    );
    assert_eq!(
        rtf_to_plain_text(br"{\rtf1\ansi\ansicpg1252 caf\'e9}"),
        "café"
    );
    let mut raw = br"{\rtf1\ansi\ansicpg936 ".to_vec();
    let (encoded, _, errors) = GB18030.encode("青山赤月");
    assert!(!errors);
    raw.extend_from_slice(&encoded);
    raw.push(b'}');
    assert_eq!(rtf_to_plain_text(&raw), "青山赤月");
}

#[test]
fn reopening_an_updated_epub_replaces_old_cached_assets() {
    let env = TempEnv::new("epub_asset_refresh");
    let path = env.lib_dir.join("updated.epub");
    for image in [b"old picture".as_slice(), b"new updated picture".as_slice()] {
        build_zip(&path, &[
            ("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#),
            ("OEBPS/content.opf", br#"<package><manifest><item id="ch" href="ch.xhtml"/></manifest><spine><itemref idref="ch"/></spine></package>"#),
            ("OEBPS/ch.xhtml", "<html><body><p>本章正文。</p><img src=\"picture.svg\"/></body></html>".as_bytes()),
            ("OEBPS/picture.svg", image),
        ]);
        extract_for_reader(&path, Some(&env.cache_dir), None).unwrap();
        assert_eq!(
            fs::read(env.cache_dir.join("OEBPS/picture.svg")).unwrap(),
            image
        );
    }
}

#[test]
fn long_epub_preserves_continuations_tail_anchor_and_entity_named_image() {
    let env = TempEnv::new("long_epub");
    let path = env.lib_dir.join("long.epub");
    let chapter = format!("<html><body><h2>第一章</h2><p>{}</p><p id=\"尾注\">结尾</p><img src=\"photo &amp; moon.svg\"/></body></html>", "正文甲乙🌙".repeat(20_000));
    build_zip(&path, &[
        ("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#),
        ("OEBPS/content.opf", br#"<package><manifest><item id="ch" href="ch.xhtml"/></manifest><spine><itemref idref="ch"/></spine></package>"#),
        ("OEBPS/ch.xhtml", chapter.as_bytes()),
        ("OEBPS/photo & moon.svg", b"<svg/>")
    ]);
    let book = extract_for_reader(&path, Some(&env.cache_dir), None).unwrap();
    assert!(book.sections.len() > 1);
    assert!(book
        .sections
        .iter()
        // Search text includes paragraph separators added from HTML tags.
        .all(|s| s.text.chars().filter(|&c| c != '\n').count() <= 45_000
            && s.source_path.as_deref() == Some("OEBPS/ch.xhtml")));
    assert!(book.sections[1].continues_previous);
    let last = book.sections.last().unwrap();
    assert!(last.html.contains("id=\"尾注\""));
    assert!(last.html.contains("assets/OEBPS/photo &amp; moon.svg"));
    assert_eq!(
        fs::read(env.cache_dir.join("OEBPS/photo & moon.svg")).unwrap(),
        b"<svg/>"
    );
    let full: String = book
        .sections
        .iter()
        .map(|s| s.text.replace('\n', ""))
        .collect();
    assert!(full == format!("第一章{}结尾", "正文甲乙🌙".repeat(20_000)));
}
