use crate::charset::extract_query_keys;

/// 默认场景邻近窗口字符数（约同段或前后相邻段范围）。
pub const DEFAULT_SCENE_WINDOW_CHARS: usize = 300;
/// 自定义 `~N` 窗口最小值。
pub const MIN_WINDOW_CHARS: usize = 10;
/// 自定义 `~N` 窗口最大值。
pub const MAX_WINDOW_CHARS: usize = 5_000;

/// 排除词严格度：默认仅排除真实剧情，避免因角色吐槽误杀正常书籍。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExclusionStrictness {
    /// `-词`：默认剧情级排除（跳过作者附言与角色吐槽/比喻/假设）
    PlotOnly,
    /// `--词`：严格字面排除（全书任意位置出现即排除）
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExclusionTerm {
    pub text: String,
    pub strictness: ExclusionStrictness,
}

/// 结构化解析后的用户查询。
///
/// 支持语法：
/// - `"精确短语"` / `“精确短语”`：保留引号内空格与完整字面顺序
/// - `词A 词B`：多词条件（默认场景窗口内共现）
/// - `词A >> 词B`（或 `》》` / `→`）：顺序约束（A 须先于 B 出现）
/// - `~100` / `～100`：自定义邻近窗口字数（默认 300 字）
/// - `-排除词`：剧情级排除（默认不因角色吐槽误杀）
/// - `--排除词`：严格字面排除（含对话与吐槽）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub positive_terms: Vec<String>,
    /// 顺序约束边 `(earlier_idx, later_idx)`，索引对应 `positive_terms`。
    pub ordered_pairs: Vec<(usize, usize)>,
    /// 若用户显式输入了 `~N` / `～N`，记录该自定义窗口字数。
    pub custom_window_chars: Option<usize>,
    /// 排除词列表（保留剧情排除与严格字面排除区分）。
    pub exclusions: Vec<ExclusionTerm>,
    /// 是否包含引号精确短语（用于区分精确短语与自然语句回退）。
    pub has_quoted: bool,
}

impl ParsedQuery {
    pub fn is_empty(&self) -> bool {
        self.positive_terms.is_empty() && self.exclusions.is_empty()
    }

    pub fn has_positive(&self) -> bool {
        !self.positive_terms.is_empty()
    }

    pub fn has_order_constraint(&self) -> bool {
        !self.ordered_pairs.is_empty()
    }

    /// 提取供 `FST + RoaringBitmap` 粗筛使用的全部正向特征键。
    pub fn coarse_keys(&self) -> Vec<u64> {
        let mut keys = Vec::new();
        for term in &self.positive_terms {
            keys.extend(extract_query_keys(term));
        }
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    /// 兼容展示用的排除词文本列表（小写去重）。
    pub fn excluded_display_terms(&self) -> Vec<String> {
        self.exclusions.iter().map(|e| e.text.clone()).collect()
    }
}

#[derive(Debug)]
enum RawToken {
    Word {
        text: String,
        quoted: bool,
    },
    OrderOp,
    WindowOp(usize),
    Exclude {
        text: String,
        strictness: ExclusionStrictness,
    },
}

/// 将用户原始输入解析为结构化 [`ParsedQuery`]。
pub fn parse_query(raw: &str) -> ParsedQuery {
    let tokens = tokenize(raw);
    let mut parsed = ParsedQuery::default();
    let mut prev_pos_idx: Option<usize> = None;
    let mut pending_order = false;

    for tok in tokens {
        match tok {
            RawToken::OrderOp => {
                if prev_pos_idx.is_some() {
                    pending_order = true;
                }
            }
            RawToken::WindowOp(n) => {
                let clamped = n.clamp(MIN_WINDOW_CHARS, MAX_WINDOW_CHARS);
                parsed.custom_window_chars = Some(clamped);
            }
            RawToken::Exclude { text, strictness } => {
                if text.is_empty() {
                    continue;
                }
                if let Some(existing) = parsed.exclusions.iter_mut().find(|e| e.text == text) {
                    if strictness == ExclusionStrictness::Literal {
                        existing.strictness = ExclusionStrictness::Literal;
                    }
                } else {
                    parsed.exclusions.push(ExclusionTerm { text, strictness });
                }
                pending_order = false;
            }
            RawToken::Word { text, quoted } => {
                if text.is_empty() {
                    continue;
                }
                if quoted {
                    parsed.has_quoted = true;
                }
                let idx =
                    if let Some(existing) = parsed.positive_terms.iter().position(|t| t == &text) {
                        existing
                    } else {
                        let i = parsed.positive_terms.len();
                        parsed.positive_terms.push(text);
                        i
                    };
                if pending_order {
                    if let Some(prev) = prev_pos_idx {
                        if prev != idx && !parsed.ordered_pairs.contains(&(prev, idx)) {
                            parsed.ordered_pairs.push((prev, idx));
                        }
                    }
                    pending_order = false;
                }
                prev_pos_idx = Some(idx);
            }
        }
    }

    parsed
}

fn is_open_quote(c: char) -> Option<char> {
    match c {
        '"' => Some('"'),
        '“' => Some('”'),
        _ => None,
    }
}

fn is_dash(c: char) -> bool {
    matches!(c, '-' | '－')
}

fn is_tilde(c: char) -> bool {
    matches!(c, '~' | '～')
}

fn is_term_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '，' | '、' | ',' | '；' | ';' | '+' | '＋' | '。')
}

fn tokenize(raw: &str) -> Vec<RawToken> {
    let chars: Vec<char> = raw.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < n {
        if is_term_separator(chars[i]) {
            i += 1;
            continue;
        }

        // 1. 顺序运算符 `>>` / `》》` / `→`
        if chars[i] == '→' {
            out.push(RawToken::OrderOp);
            i += 1;
            continue;
        }
        if i + 1 < n
            && ((chars[i] == '>' && chars[i + 1] == '>')
                || (chars[i] == '》' && chars[i + 1] == '》'))
        {
            out.push(RawToken::OrderOp);
            i += 2;
            continue;
        }

        // 2. 自定义窗口 `~100` / `～100`
        if is_tilde(chars[i]) {
            let mut j = i + 1;
            while j < n && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                let num_str: String = chars[i + 1..j].iter().collect();
                if let Ok(val) = num_str.parse::<usize>() {
                    out.push(RawToken::WindowOp(val));
                    i = j;
                    continue;
                }
            }
        }

        // 3. 排除前缀 `-词` / `--词` / `-"短语"` / `--"短语"`
        if is_dash(chars[i]) {
            let (strictness, next_i) = if i + 1 < n && is_dash(chars[i + 1]) {
                (ExclusionStrictness::Literal, i + 2)
            } else {
                (ExclusionStrictness::PlotOnly, i + 1)
            };
            if next_i < n && !is_term_separator(chars[next_i]) {
                let (term, consumed_to) = read_term(&chars, next_i);
                if !term.is_empty() {
                    out.push(RawToken::Exclude {
                        text: term,
                        strictness,
                    });
                }
                i = consumed_to;
                continue;
            }
            i = next_i;
            continue;
        }

        // 4. 引号精确短语或普通词项
        if let Some(close_q) = is_open_quote(chars[i]) {
            let (phrase, consumed_to) = read_quoted(&chars, i, close_q);
            if !phrase.is_empty() {
                out.push(RawToken::Word {
                    text: phrase,
                    quoted: true,
                });
            }
            i = consumed_to;
            continue;
        }

        let (word, consumed_to) = read_bare_word(&chars, i);
        if !word.is_empty() {
            out.push(RawToken::Word {
                text: word,
                quoted: false,
            });
        }
        i = consumed_to;
    }

    out
}

fn read_quoted(chars: &[char], start: usize, close_q: char) -> (String, usize) {
    let n = chars.len();
    let mut j = start + 1;
    let mut buf = String::new();
    while j < n {
        if chars[j] == close_q || (close_q == '”' && chars[j] == '"') {
            return (buf.trim().to_string(), j + 1);
        }
        buf.push(chars[j]);
        j += 1;
    }
    // 未闭合引号：退化为取剩余文本
    (buf.trim().to_string(), n)
}

fn read_term(chars: &[char], start: usize) -> (String, usize) {
    if start < chars.len() {
        if let Some(close_q) = is_open_quote(chars[start]) {
            return read_quoted(chars, start, close_q);
        }
    }
    read_bare_word(chars, start)
}

fn read_bare_word(chars: &[char], start: usize) -> (String, usize) {
    let n = chars.len();
    let mut j = start;
    let mut buf = String::new();
    while j < n {
        let c = chars[j];
        if is_term_separator(c) || c == '→' {
            break;
        }
        if j + 1 < n && ((c == '>' && chars[j + 1] == '>') || (c == '》' && chars[j + 1] == '》'))
        {
            break;
        }
        // 支持无空格内联窗口如 `师兄~100夺舍`
        if is_tilde(c) && j + 1 < n && chars[j + 1].is_ascii_digit() {
            break;
        }
        buf.push(c);
        j += 1;
    }
    let clean = buf
        .trim_matches(|c| matches!(c, '"' | '“' | '”'))
        .to_string();
    (clean, j)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_phrases_order_window_and_exclusions() {
        let q = parse_query(r#""为了赏金 出卖" 救人 >> 出卖 ~120 -触手 --"绝对禁止""#);
        assert_eq!(q.positive_terms, vec!["为了赏金 出卖", "救人", "出卖"]);
        assert_eq!(q.ordered_pairs, vec![(1, 2)]);
        assert_eq!(q.custom_window_chars, Some(120));
        assert_eq!(
            q.exclusions,
            vec![
                ExclusionTerm {
                    text: "触手".into(),
                    strictness: ExclusionStrictness::PlotOnly,
                },
                ExclusionTerm {
                    text: "绝对禁止".into(),
                    strictness: ExclusionStrictness::Literal,
                },
            ]
        );
    }

    #[test]
    fn parses_compact_inline_operators() {
        let q = parse_query("救了>>赏金>>出卖 师兄~80夺舍");
        assert_eq!(
            q.positive_terms,
            vec!["救了", "赏金", "出卖", "师兄", "夺舍"]
        );
        assert_eq!(q.ordered_pairs, vec![(0, 1), (1, 2)]);
        assert_eq!(q.custom_window_chars, Some(80));
    }

    #[test]
    fn keeps_literal_tilde_inside_quotes() {
        let q = parse_query(r#""不要~100" 剧情"#);
        assert_eq!(q.positive_terms, vec!["不要~100", "剧情"]);
        assert_eq!(q.custom_window_chars, None);
    }

    #[test]
    fn handles_only_exclusions_and_fullwidth_dashes() {
        let q = parse_query("－背叛 －－系统");
        assert!(!q.has_positive());
        assert_eq!(
            q.exclusions,
            vec![
                ExclusionTerm {
                    text: "背叛".into(),
                    strictness: ExclusionStrictness::PlotOnly,
                },
                ExclusionTerm {
                    text: "系统".into(),
                    strictness: ExclusionStrictness::Literal,
                },
            ]
        );
    }
}
