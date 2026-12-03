use encoding_rs::GB18030;
use std::borrow::Cow;

/// 自动解码小说字节流：优先零拷贝验证 UTF-8（跳过 BOM），失败则用 GB18030 转码。
///
/// 返回 `(解码后的文本, is_utf8)`。
pub fn decode_novel_bytes(raw: &[u8]) -> (Cow<'_, str>, bool) {
    let bytes = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    match std::str::from_utf8(bytes) {
        Ok(s) => (Cow::Borrowed(s), true),
        Err(_) => {
            let (cow, _, _) = GB18030.decode(bytes);
            (cow, false)
        }
    }
}

/// 判断是否为有效检索字符（过滤空白符与常见标点，保留汉字、字母、数字）。
#[inline]
pub fn is_searchable_char(c: char) -> bool {
    !c.is_whitespace()
        && !c.is_ascii_punctuation()
        && !matches!(
            c,
            '，' | '。'
                | '！'
                | '？'
                | '、'
                | '；'
                | '：'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '（'
                | '）'
                | '《'
                | '》'
                | '【'
                | '】'
                | '…'
                | '—'
                | '　'
        )
}

/// 将单个字符打包为固定 `u64` 键（高字节 `0x01` 标识 Unigram，避免 FST 字符串分配开销）。
#[inline]
pub fn pack_unigram_key(c: char) -> u64 {
    0x0100_0000_0000_0000 | (c as u64)
}

/// 将相邻双字打包为固定 `u64` 键（高字节 `0x02` 标识 Bigram，Unicode 码点占 21 位）。
#[inline]
pub fn pack_bigram_key(c1: char, c2: char) -> u64 {
    0x0200_0000_0000_0000 | ((c1 as u64) << 21) | (c2 as u64)
}

/// 从整本小说正文中提取所有去重后的 Unigram 与 Bigram 特征键。
///
/// 一本书内同一特征无论出现多少次（例如「韩立」出现 10,000 次），
/// 通过 `sort_unstable` + `dedup` 彻底去重，仅保留 1 个键位。
pub fn extract_document_keys(text: &str) -> Vec<u64> {
    const INITIAL_DEDUP_THRESHOLD: usize = 262_144;
    let estimated_cap = (text.len() / 2).clamp(256, INITIAL_DEDUP_THRESHOLD);
    let mut keys = Vec::with_capacity(estimated_cap);
    let mut next_dedup_at = INITIAL_DEDUP_THRESHOLD;

    let mut prev: Option<char> = None;
    for c in text.chars() {
        if is_searchable_char(c) {
            keys.push(pack_unigram_key(c));
            if let Some(p) = prev {
                keys.push(pack_bigram_key(p, c));
            }
            prev = Some(c);
            if keys.len() >= next_dedup_at {
                keys.sort_unstable();
                keys.dedup();
                next_dedup_at = keys.len().saturating_mul(2).max(INITIAL_DEDUP_THRESHOLD);
            }
        } else {
            prev = None;
        }
    }

    keys.sort_unstable();
    keys.dedup();
    keys.shrink_to_fit();
    keys
}

/// 将用户查询串按连续有效字符切分并生成粗筛特征键：
/// - 长度 `== 1` 的连续有效字符段：生成 `pack_unigram_key(c)`；
/// - 长度 `>= 2` 的连续有效字符段：通过滑动窗口生成全部相邻 `pack_bigram_key(c1, c2)`。
pub fn extract_query_keys(query: &str) -> Vec<u64> {
    let mut keys = Vec::new();
    let mut run: Vec<char> = Vec::new();

    let flush_run = |run: &mut Vec<char>, out: &mut Vec<u64>| {
        match run.len() {
            0 => {}
            1 => out.push(pack_unigram_key(run[0])),
            _ => {
                for win in run.windows(2) {
                    out.push(pack_bigram_key(win[0], win[1]));
                }
            }
        }
        run.clear();
    };

    for c in query.chars() {
        if is_searchable_char(c) {
            run.push(c);
        } else {
            flush_run(&mut run, &mut keys);
        }
    }
    flush_run(&mut run, &mut keys);

    keys.sort_unstable();
    keys.dedup();
    keys
}

/// 按空白切分多关键词查询（保持顺序并去除重复词）。
pub fn split_query_terms(query: &str) -> Vec<&str> {
    let mut terms = Vec::new();
    for term in query.split_whitespace() {
        if !term.is_empty() && !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_utf8_bom_and_gb18030() {
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice("凡人修仙传".as_bytes());
        let (text, is_utf8) = decode_novel_bytes(&utf8_bom);
        assert!(is_utf8);
        assert_eq!(text.as_ref(), "凡人修仙传");

        let (gb_bytes, _, _) = GB18030.encode("第一章 韩立离开七玄门");
        let (text2, is_utf8_2) = decode_novel_bytes(&gb_bytes);
        assert!(!is_utf8_2);
        assert_eq!(text2.as_ref(), "第一章 韩立离开七玄门");
    }

    #[test]
    fn test_extract_query_keys_unigram_and_bigram() {
        let single = extract_query_keys("剑");
        assert_eq!(single, vec![pack_unigram_key('剑')]);

        let multi = extract_query_keys("杀人放火");
        let mut expected = vec![
            pack_bigram_key('杀', '人'),
            pack_bigram_key('人', '放'),
            pack_bigram_key('放', '火'),
        ];
        expected.sort_unstable();
        assert_eq!(multi, expected);

        let spaced = extract_query_keys("韩立 杀人");
        let mut expected_spaced = vec![pack_bigram_key('韩', '立'), pack_bigram_key('杀', '人')];
        expected_spaced.sort_unstable();
        assert_eq!(spaced, expected_spaced);
    }

    #[test]
    fn test_extract_document_keys_dedup() {
        let keys = extract_document_keys("韩立，韩立！韩立。");
        let mut expected = vec![
            pack_unigram_key('韩'),
            pack_unigram_key('立'),
            pack_bigram_key('韩', '立'),
        ];
        expected.sort_unstable();
        assert_eq!(keys, expected);
    }
}
