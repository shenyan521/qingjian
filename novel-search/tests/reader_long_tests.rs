use novel_search::format::split_text_into_sections;
use novel_search::{decode_text_smart, TextEncoding};

#[test]
fn reader_splits_a_single_huge_unicode_paragraph_without_losing_text() {
    let text = "长篇🌙<&甲乙".repeat(40_000);
    let sections = split_text_into_sections(&text, "长篇", true).unwrap();
    assert!(
        sections.len() > 1,
        "a huge paragraph must not become one WebView page"
    );
    assert!(sections.iter().all(|s| s.text.chars().count() <= 45_000));
    assert_eq!(
        sections.iter().map(|s| s.text.as_str()).collect::<String>(),
        text
    );
    assert!(sections.iter().all(|s| s.html.contains("data-s=\"0\"")));
    assert!(sections[0].html.contains("&lt;&amp;"));
}

#[test]
fn reader_bounds_sections_before_appending_a_long_line_and_keeps_headings() {
    let text = format!(
        "第一章 初见\n{}\n{}\n第二章 归来\n结尾",
        "甲".repeat(44_990),
        "乙".repeat(60_000)
    );
    let sections = split_text_into_sections(&text, "书名", true).unwrap();
    assert!(sections.iter().all(|s| s.text.chars().count() <= 45_000));
    assert_eq!(sections.last().unwrap().title, "第二章 归来");
    assert_eq!(
        sections
            .iter()
            .map(|s| s.text.replace('\n', ""))
            .collect::<String>(),
        text.replace('\n', "")
    );
    assert_eq!(sections.last().unwrap().text, "第二章 归来\n结尾");
}

#[test]
fn ordinary_chapters_keep_their_section_and_sentence_indices() {
    let sections =
        split_text_into_sections("第一章 初见\n甲乙\n丙丁\n第二章 归来\n结尾", "书名", true)
            .unwrap();
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].text, "第一章 初见\n甲乙\n丙丁");
    assert!(sections[0].html.contains("data-s=\"2\">丙丁"));
    assert!(sections[1].html.contains("data-s=\"0\">第二章 归来"));
}

#[test]
fn ordinary_paragraph_boundaries_keep_existing_saved_section_indices() {
    let first = "甲".repeat(44_990);
    let second = "乙".repeat(20);
    let third = "丙".repeat(30);
    let sections =
        split_text_into_sections(&format!("{first}\n{second}\n{third}"), "书名", true).unwrap();
    assert_eq!(sections.len(), 2);
    assert!(
        sections[0].text == format!("{first}\n{second}"),
        "existing paragraph grouping must remain stable"
    );
    assert_eq!(sections[1].text, third);
}

#[test]
fn bomless_utf16_ascii_and_chinese_are_detected_before_utf8_and_control_cleanup() {
    for text in [
        "A short ASCII book without a BOM",
        "Chapter 1\n这是正文里的青山和赤月。\n",
    ] {
        for (big_endian, expected) in [
            (false, TextEncoding::Utf16Le),
            (true, TextEncoding::Utf16Be),
        ] {
            let raw: Vec<u8> = text
                .encode_utf16()
                .flat_map(|u| {
                    if big_endian {
                        u.to_be_bytes()
                    } else {
                        u.to_le_bytes()
                    }
                })
                .collect();
            let (decoded, encoding) = decode_text_smart(&raw, None).unwrap();
            assert_eq!(decoded, text);
            assert_eq!(encoding, expected);
        }
    }
}

#[test]
fn sparse_dirty_nul_bytes_in_utf8_do_not_turn_it_into_bomless_utf16() {
    for (raw, expected) in [
        ("ab\0cd", "abcd"),
        ("abc\0def\0", "abcdef"),
        ("plain\0text", "plaintext"),
    ] {
        let (text, encoding) = decode_text_smart(raw.as_bytes(), None).unwrap();
        assert_eq!(text, expected);
        assert_eq!(encoding, TextEncoding::Utf8);
    }
}

#[test]
fn mixed_utf8_and_big5_lines_keep_traditional_characters() {
    let text = "少俠手執龍泉寶劍傲視群雄。";
    let mut raw = "第一章 混编\n".as_bytes().to_vec();
    let (encoded, _, errors) = encoding_rs::BIG5.encode(text);
    assert!(!errors);
    raw.extend_from_slice(&encoded);
    raw.push(b'\n');
    let (decoded, _) = decode_text_smart(&raw, None).unwrap();
    assert!(decoded.contains(text), "{decoded}");
}
