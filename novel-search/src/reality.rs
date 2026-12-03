use crate::searcher::is_chapter_title_line;
use aho_corasick::AhoCorasick;
use std::sync::OnceLock;

/// 命中片段的叙事真实度分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HitRealityKind {
    /// 纯叙事正文真实发生 (1.0)
    Narration,
    /// 对话中陈述真实剧情 (0.75)
    FactualDialogue,
    /// 心理活动陈述事实 (0.65)
    FactualThought,
    /// 比喻 / 假设 / 担心 / 梦境 / 传闻 / 未确认疑问 (0.15)
    IrrealisOrMetaphor,
    /// 角色吐槽 / 玩梗 / 反问 / 明确否定 (0.05)
    BanterOrNegation,
    /// 作者附言 / PS / 推书 / 求票 (0.0)
    AuthorNote,
}

impl HitRealityKind {
    /// 是否属于真实剧情内容（默认检索与剧情级 `-排除词` 均以此为准）。
    #[inline]
    pub fn is_real_content(self) -> bool {
        matches!(
            self,
            Self::Narration | Self::FactualDialogue | Self::FactualThought
        )
    }

    /// 是否为作者附言/推书等章节外噪声（直接忽略，不进折叠区）。
    #[inline]
    pub fn is_author_note(self) -> bool {
        matches!(self, Self::AuthorNote)
    }

    /// 前端与接口使用的简洁中文标签。
    #[inline]
    pub fn label(self) -> &'static str {
        match self {
            Self::Narration => "叙事",
            Self::FactualDialogue => "实情对话",
            Self::FactualThought => "心理",
            Self::IrrealisOrMetaphor => "比喻/假设",
            Self::BanterOrNegation => "角色吐槽",
            Self::AuthorNote => "作者附言",
        }
    }

    /// 供 JSON 序列化的稳定标识。
    #[inline]
    pub fn code(self) -> &'static str {
        match self {
            Self::Narration => "narration",
            Self::FactualDialogue => "factual_dialogue",
            Self::FactualThought => "factual_thought",
            Self::IrrealisOrMetaphor => "irrealis",
            Self::BanterOrNegation => "banter",
            Self::AuthorNote => "author_note",
        }
    }

    #[inline]
    pub fn default_score(self) -> f32 {
        match self {
            Self::Narration => 1.0,
            Self::FactualDialogue => 0.75,
            Self::FactualThought => 0.65,
            Self::IrrealisOrMetaphor => 0.15,
            Self::BanterOrNegation => 0.05,
            Self::AuthorNote => 0.0,
        }
    }
}

/// 单处命中经过抗吐槽与叙事真实度状态机评估后的结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RealityAssessment {
    pub kind: HitRealityKind,
    pub score: f32,
}

impl RealityAssessment {
    #[inline]
    pub fn from_kind(kind: HitRealityKind) -> Self {
        Self {
            kind,
            score: kind.default_score(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanKind {
    Dialogue,
    Parenthetical,
}

#[derive(Debug, Clone, Copy)]
struct TextSpan {
    start: usize,
    end: usize,
    kind: SpanKind,
}

struct RealityMatchers {
    author_body: AhoCorasick,
    banter_verbs: AhoCorasick,
    banter_thought: AhoCorasick,
    plain_thought: AhoCorasick,
    meta_words: AhoCorasick,
    rhetorical: AhoCorasick,
    factual_dialogue_verbs: AhoCorasick,
    simile_strong_before: AhoCorasick,
    simile_after: AhoCorasick,
    irrealis_before: AhoCorasick,
    irrealis_after: AhoCorasick,
    double_neg: AhoCorasick,
    neg_strong: AhoCorasick,
    neg_after: AhoCorasick,
    short_neg_whitelist: AhoCorasick,
}

fn matchers() -> &'static RealityMatchers {
    static INSTANCE: OnceLock<RealityMatchers> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let build = |patterns: &[&str]| -> AhoCorasick {
            AhoCorasick::new(patterns).expect("static reality patterns must compile")
        };
        RealityMatchers {
            author_body: build(&[
                "作者有话说",
                "作者菌",
                "推一本",
                "推荐一本",
                "基友新书",
                "好友新书",
                "朋友的新书",
                "隔壁新书",
                "新书已发",
                "求月票",
                "求推荐票",
                "求收藏",
                "求订阅",
                "求打赏",
                "书友群",
                "读者群",
                "读者都在吐槽",
                "读者吐槽",
                "书评区",
                "本章说",
                "加更规则",
                "防盗章节",
                "正版订阅",
                "请假条",
            ]),
            banter_verbs: build(&[
                "吐槽",
                "调侃",
                "打趣",
                "开玩笑",
                "玩笑道",
                "开着玩笑",
                "戏谑",
                "嘲讽",
                "讥讽",
                "调笑",
                "嗤笑",
                "笑骂",
                "没好气",
                "翻了个白眼",
                "翻白眼",
                "白了他一眼",
                "白了她一眼",
                "白了对方一眼",
                "白了那人一眼",
                "白了眼",
                "嘴角抽",
                "嘴角一抽",
                "嘴角直抽",
                "无语道",
                "无语地",
                "满头黑线",
                "哄笑",
                "起哄",
                "胡扯",
                "瞎说",
                "胡说八道",
                "鬼扯",
                "贫嘴",
                "耍宝",
                "玩梗",
                "抖机灵",
                "阴阳怪气",
                "干笑",
                "噗嗤",
                "哈哈哈",
                "开涮",
            ]),
            banter_thought: build(&[
                "心里吐槽",
                "暗自吐槽",
                "忍不住吐槽",
                "内心吐槽",
                "内心疯狂吐槽",
                "疯狂吐槽",
                "腹诽",
                "脑补",
                "胡思乱想",
                "异想天开",
                "开玩笑地想",
                "满头黑线",
            ]),
            plain_thought: build(&[
                "心想",
                "暗想",
                "心道",
                "暗道",
                "心里想",
                "心中暗道",
                "心里嘀咕",
                "思忖",
                "暗自思量",
                "念头一闪",
            ]),
            meta_words: build(&[
                "小说",
                "网文",
                "轻小说",
                "动漫",
                "动画",
                "漫画",
                "里番",
                "本子",
                "电影",
                "电视剧",
                "剧本",
                "套路",
                "剧情",
                "桥段",
                "既视感",
                "玩梗",
                "烂梗",
                "热梗",
                "什么梗",
                "二次元",
                "画风",
                "主角光环",
                "反派模板",
                "龙傲天",
                "霸道总裁",
                "三流小说",
                "地摊文学",
                "同人",
                "黄油",
                "galgame",
                "PLAY",
                "play",
                "Play",
            ]),
            rhetorical: build(&[
                "你以为",
                "不会吧",
                "该不会",
                "难道",
                "怎么可能",
                "哪有",
                "哪来的",
                "少来",
                "得了吧",
                "省省吧",
                "拉倒吧",
                "开什么玩笑",
                "开玩笑",
                "什么鬼",
                "啥玩意",
                "卧槽",
                "我靠",
                "我擦",
                "我去",
                "神经病",
                "脑子有病",
                "想什么呢",
                "少看点",
                "别瞎说",
                "别胡说",
                "放屁",
                "滚蛋",
                "鬼才",
                "才怪",
                "做梦呢",
                "想得美",
                "想屁吃",
                "搞笑吧",
                "逗我呢",
                "忽悠谁呢",
                "糊弄鬼呢",
                "莫非",
                "不成？",
                "不成?",
                "哈哈",
                "才不是",
                "又不是",
            ]),
            factual_dialogue_verbs: build(&[
                "承认",
                "坦白",
                "交代",
                "供认",
                "宣布",
                "宣告",
                "冷冷道",
                "冷冷承认",
                "冷声道",
                "沉声道",
                "低声道",
                "平静道",
                "淡淡道",
                "怒吼",
                "咆哮",
                "嘶吼",
                "哭诉",
                "泣声道",
                "颤声道",
                "咬牙切齿",
                "咬牙道",
                "证实",
                "确认",
                "禀报",
                "汇报",
                "告知",
            ]),
            simile_strong_before: build(&[
                "简直像",
                "就像",
                "好像",
                "活像",
                "好比",
                "堪比",
                "仿佛",
                "宛如",
                "犹如",
                "如同",
                "宛若",
                "仿若",
                "像极了",
                "像个",
                "像是",
                "像什么",
            ]),
            simile_after: build(&["一样", "似的", "一般", "般"]),
            irrealis_before: build(&[
                "如果",
                "要是",
                "假如",
                "倘若",
                "若是",
                "万一",
                "假设",
                "假使",
                "设想",
                "差点",
                "险些",
                "生怕",
                "最怕",
                "害怕",
                "担心",
                "担忧",
                "唯恐",
                "只怕",
                "怕被",
                "怕自己",
                "免得",
                "以免",
                "防止",
                "预防",
                "避免",
                "提防",
                "防备",
                "幸好没",
                "还好没",
                "梦里",
                "梦中",
                "做梦",
                "梦见",
                "噩梦",
                "梦境",
                "幻觉",
                "幻想",
                "妄想",
                "脑补",
                "还以为",
                "误以为",
                "错以为",
                "以为是",
                "以为会",
                "听说",
                "据说",
                "传闻",
                "谣言",
                "流言",
                "道听途说",
            ]),
            irrealis_after: build(&[
                "就好了",
                "的话",
                "才好",
                "就惨了",
                "就糟了",
                "就完了",
                "怎么办",
            ]),
            double_neg: build(&[
                "不得不",
                "无不",
                "并非不",
                "不是不",
                "不是没有",
                "并非没有",
                "没法不",
                "不能不",
                "不可能不",
                "岂能不",
                "莫不",
                "何尝不",
                "哪能不",
            ]),
            neg_strong: build(&[
                "没有",
                "并未",
                "未曾",
                "从未",
                "绝不",
                "绝不会",
                "绝非",
                "决不",
                "决不会",
                "才不",
                "才不是",
                "才不会",
                "根本不",
                "根本不是",
                "根本没",
                "压根不",
                "压根没",
                "并不是",
                "并非",
                "不是",
                "不会",
                "不能",
                "不可能",
                "不可",
                "不要",
                "无需",
                "不用",
                "不曾",
                "无意",
                "拒绝",
                "否认",
                "绝无",
                "毫不",
                "毫无",
                "又不是",
                "可不是",
                "哪会",
                "哪能",
                "怎会",
                "岂会",
                "免谈",
                "别想",
                "休想",
                "禁止",
                "杜绝",
                "不准",
                "不许",
                "不允许",
            ]),
            neg_after: build(&["才怪", "个屁", "个鬼", "才不是", "不可能", "是不可能的"]),
            short_neg_whitelist: build(&[
                "没错",
                "没事",
                "没关系",
                "没问题",
                "无所谓",
                "无比",
                "无奈",
                "无敌",
                "无限",
                "无尽",
                "无数",
                "无边",
                "无法",
                "无力",
                "无聊",
                "无语",
                "非常",
                "非凡",
                "未来",
                "别人",
                "别的",
                "别处",
                "告别",
                "分别",
                "离别",
                "特别",
            ]),
        }
    })
}

/// 判断一段文本是否为作者附言 / PS / 推书 / 求票等非正文噪声。
pub fn is_author_note_paragraph(para: &str, near_chapter_edge: bool) -> bool {
    let trimmed = para.trim();
    if trimmed.is_empty() {
        return false;
    }
    let stripped = trimmed.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '【' | '[' | '（' | '(' | '—' | '-' | '*' | '=' | '·')
    });
    let lower_head: String = stripped
        .chars()
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase();

    const PREFIXES: &[&str] = &[
        "ps:",
        "ps：",
        "ps ",
        "p.s.",
        "p.s:",
        "p.s：",
        "作者有话说",
        "作者的话",
        "作者菌",
        "作者说",
        "作者注",
        "题外话",
        "上架感言",
        "完本感言",
        "感言：",
        "感言:",
        "请假条",
        "推书：",
        "推书:",
        "新书推荐",
        "求月票",
        "求收藏",
        "求推荐",
        "求订阅",
        "求打赏",
        "本章完",
        "未完待续",
        "防盗章",
        "书友群",
        "读者群",
        "通知：",
        "通知:",
    ];
    if PREFIXES.iter().any(|p| lower_head.starts_with(p)) {
        return true;
    }

    let char_len = trimmed.chars().count();
    if (char_len <= 260 || near_chapter_edge) && matchers().author_body.is_match(trimmed) {
        return true;
    }

    false
}

/// 对单段（或多段拼接窗口）内的一组命中区间执行 Layer A 叙事真实度与抗吐槽判定。
///
/// - `prev_para` / `next_para`：相邻上下文段落（用于识别引号外归属动词及章边界）
/// - `para`：包含 `match_ranges` 的当前文本
/// - `match_ranges`：全部查询命中词在 `para` 中的 UTF-8 字节区间
/// - `near_chapter_edge`：是否临近章节开头/结尾
pub fn assess_hit_reality(
    prev_para: &str,
    para: &str,
    next_para: &str,
    match_ranges: &[(usize, usize)],
    near_chapter_edge: bool,
) -> RealityAssessment {
    if match_ranges.is_empty() {
        return RealityAssessment::from_kind(HitRealityKind::Narration);
    }

    // 1. 作者附言 / 推书检查：针对命中所处的实际行检查，避免多段窗口误伤相邻正文段
    let mut worst = RealityAssessment::from_kind(HitRealityKind::Narration);
    let spans = parse_text_spans(para);

    for &(m_start, m_end) in match_ranges {
        if m_start >= m_end
            || m_end > para.len()
            || !para.is_char_boundary(m_start)
            || !para.is_char_boundary(m_end)
        {
            continue;
        }
        let (line_start, line_end) = enclosing_line_bounds(para, m_start, m_end);
        let line = &para[line_start..line_end];
        if is_author_note_paragraph(line, near_chapter_edge) {
            return RealityAssessment::from_kind(HitRealityKind::AuthorNote);
        }

        let single = assess_single_match(
            prev_para,
            para,
            next_para,
            &spans,
            m_start,
            m_end,
            match_ranges,
        );
        if single.score < worst.score {
            worst = single;
        }
    }

    worst
}

/// 针对简介 `intro` 等短文本的轻量现实性检查（防“无背叛”“没有触手”误命中）。
pub fn assess_intro_reality(intro: &str, match_ranges: &[(usize, usize)]) -> RealityAssessment {
    assess_hit_reality("", intro, "", match_ranges, false)
}

fn assess_single_match(
    prev_para: &str,
    para: &str,
    next_para: &str,
    spans: &[TextSpan],
    m_start: usize,
    m_end: usize,
    all_matches: &[(usize, usize)],
) -> RealityAssessment {
    let m = matchers();

    // 优先检查括号旁白（即使括号嵌套在对话或叙事内，也优先判为括号吐槽）
    let enclosing_paren = spans
        .iter()
        .find(|s| s.kind == SpanKind::Parenthetical && m_start >= s.start && m_end <= s.end);
    let enclosing_dialogue = spans
        .iter()
        .find(|s| s.kind == SpanKind::Dialogue && m_start >= s.start && m_end <= s.end);

    if let Some(paren) = enclosing_paren {
        let inner = &para[paren.start..paren.end];
        let outside_ctx = collect_outside_text(prev_para, para, next_para, paren.start, paren.end);
        let has_banter_cue = m.banter_verbs.is_match(&outside_ctx)
            || m.banter_thought.is_match(&outside_ctx)
            || m.banter_verbs.is_match(inner)
            || m.rhetorical.is_match(inner)
            || has_non_overlapping_meta(para, paren.start, paren.end, all_matches)
            || inner.contains('？')
            || inner.contains('?')
            || inner.contains("吧")
            || inner.contains("雾")
            || inner.contains("笑");
        return if has_banter_cue {
            RealityAssessment::from_kind(HitRealityKind::BanterOrNegation)
        } else {
            RealityAssessment::from_kind(HitRealityKind::IrrealisOrMetaphor)
        };
    }

    if let Some(dlg) = enclosing_dialogue {
        return assess_dialogue_match(prev_para, para, next_para, dlg, m_start, m_end, all_matches);
    }

    // 非引号、非括号：区分心理活动与纯叙事
    let (line_start, line_end) = enclosing_line_bounds(para, m_start, m_end);
    let line = &para[line_start..line_end];
    let rel_start = m_start - line_start;
    let rel_end = m_end - line_start;

    let prefix_window = slice_chars_before(line, rel_start, 48);
    let is_banter_thought = m.banter_thought.is_match(prefix_window)
        || (m.banter_verbs.is_match(prefix_window)
            && !m.factual_dialogue_verbs.is_match(prefix_window));
    let is_plain_thought = m.plain_thought.is_match(prefix_window);

    let (clause_start, clause_end, clause_punct) = extract_clause_bounds(line, rel_start, rel_end);
    let before_in_clause = &line[clause_start..rel_start];
    let after_in_clause = &line[rel_end..clause_end];
    let sentence = extract_sentence(line, rel_start, rel_end);

    if is_banter_thought {
        return RealityAssessment::from_kind(HitRealityKind::BanterOrNegation);
    }

    // 即使在叙事中，出现紧邻的元叙事玩梗或吐槽表达也判为吐槽
    if has_non_overlapping_meta(
        para,
        line_start + clause_start,
        line_start + clause_end,
        all_matches,
    ) && (m.banter_verbs.is_match(sentence)
        || m.rhetorical.is_match(sentence)
        || sentence.contains("既视感")
        || sentence.contains("里番")
        || sentence.contains("本子")
        || sentence.contains("套路")
        || sentence.contains("烂梗")
        || sentence.contains("玩梗"))
    {
        return RealityAssessment::from_kind(HitRealityKind::BanterOrNegation);
    }

    if is_negated_in_clause(before_in_clause, after_in_clause) {
        return RealityAssessment::from_kind(HitRealityKind::BanterOrNegation);
    }

    if is_simile_target(before_in_clause, after_in_clause)
        || is_irrealis_in_clause(line, clause_start, before_in_clause, after_in_clause)
    {
        return RealityAssessment::from_kind(HitRealityKind::IrrealisOrMetaphor);
    }

    if is_plain_thought {
        if m.rhetorical.is_match(sentence)
            || clause_punct.contains('？')
            || clause_punct.contains('?')
            || sentence.ends_with('？')
            || sentence.ends_with('?')
        {
            return RealityAssessment::from_kind(HitRealityKind::BanterOrNegation);
        }
        return RealityAssessment::from_kind(HitRealityKind::FactualThought);
    }

    RealityAssessment::from_kind(HitRealityKind::Narration)
}

fn assess_dialogue_match(
    prev_para: &str,
    para: &str,
    next_para: &str,
    dlg: &TextSpan,
    m_start: usize,
    m_end: usize,
    all_matches: &[(usize, usize)],
) -> RealityAssessment {
    let m = matchers();
    let quote_text = &para[dlg.start..dlg.end];
    let rel_start = m_start - dlg.start;
    let rel_end = m_end - dlg.start;

    let (clause_start, clause_end, clause_punct) =
        extract_clause_bounds(quote_text, rel_start, rel_end);
    let before_in_clause = &quote_text[clause_start..rel_start];
    let after_in_clause = &quote_text[rel_end..clause_end];
    let sentence = extract_sentence(quote_text, rel_start, rel_end);

    // 1. 收集引号外的归属上下文（本段引号外 + 前后段近端各 40 字）
    let outside_ctx = collect_outside_text(prev_para, para, next_para, dlg.start, dlg.end);
    let has_banter_verb =
        m.banter_verbs.is_match(&outside_ctx) || m.banter_verbs.is_match(sentence);
    let has_meta = has_non_overlapping_meta(para, dlg.start, dlg.end, all_matches);
    let has_rhetorical = m.rhetorical.is_match(sentence);
    let is_question = clause_punct.contains('？')
        || clause_punct.contains('?')
        || sentence.ends_with('？')
        || sentence.ends_with('?')
        || sentence.contains("？！")
        || sentence.contains("！？");

    // 强吐槽 / 玩梗 / 反问信号
    if has_banter_verb || has_rhetorical || has_meta {
        return RealityAssessment::from_kind(HitRealityKind::BanterOrNegation);
    }

    // 反问语气词 + 问号（如“...吗？”“...吧？”“...啊？”）
    if is_question {
        let q_trim = sentence.trim_end_matches(['？', '?', '！', '!', '”', '」', '』', '"', ' ']);
        let rhetorical_tail = q_trim.ends_with('吗')
            || q_trim.ends_with('吧')
            || q_trim.ends_with('啊')
            || q_trim.ends_with('呀')
            || q_trim.ends_with('呢')
            || q_trim.ends_with("不成");
        return if rhetorical_tail {
            RealityAssessment::from_kind(HitRealityKind::BanterOrNegation)
        } else {
            // 普通疑问句无法证实事件已经发生，归为未确认假设/疑问
            RealityAssessment::from_kind(HitRealityKind::IrrealisOrMetaphor)
        };
    }

    // 2. 子句级否定检查（如“我绝不会背叛宗门！”）
    if is_negated_in_clause(before_in_clause, after_in_clause) {
        return RealityAssessment::from_kind(HitRealityKind::BanterOrNegation);
    }

    // 3. 子句级比喻 / 假设 / 担忧 / 梦境 / 传闻检查
    if is_simile_target(before_in_clause, after_in_clause)
        || is_irrealis_in_clause(quote_text, clause_start, before_in_clause, after_in_clause)
    {
        return RealityAssessment::from_kind(HitRealityKind::IrrealisOrMetaphor);
    }

    // 4. 陈述句且无吐槽/反问/假设/否定：视为实情对话（防误杀真实剧情供认/陈述）
    let _factual_verb = m.factual_dialogue_verbs.is_match(&outside_ctx);
    RealityAssessment::from_kind(HitRealityKind::FactualDialogue)
}

/// 检查在 `para[win_start..win_end]` 中是否存在不与用户查询词重叠的元叙事玩梗词。
fn has_non_overlapping_meta(
    para: &str,
    win_start: usize,
    win_end: usize,
    all_matches: &[(usize, usize)],
) -> bool {
    let slice = &para[win_start..win_end];
    for mat in matchers().meta_words.find_iter(slice) {
        let abs_start = win_start + mat.start();
        let abs_end = win_start + mat.end();
        let overlaps_query = all_matches
            .iter()
            .any(|&(qs, qe)| abs_start < qe && qs < abs_end);
        if !overlaps_query {
            return true;
        }
    }
    false
}

/// 方向感知的比喻检测：仅当命中词充当喻体（如“像[词]一样”、“如[词]般”）时判定为比喻，
/// 避免误伤“[词]像铁链一样缠住他”这类真实主体描写。
fn is_simile_target(before_in_clause: &str, after_in_clause: &str) -> bool {
    let m = matchers();
    let near_before = tail_chars(before_in_clause, 16);
    let near_after = head_chars(after_in_clause, 8);

    // 强比喻前缀（简直像 / 仿佛 / 宛如 / 如同 / 堪比 等）在命中词之前
    if m.simile_strong_before.is_match(near_before) {
        return true;
    }

    // 紧贴后缀“般 / 一样 / 似的”
    let after_trimmed = near_after.trim_start_matches(['的', '之']);
    if after_trimmed.starts_with("一样")
        || after_trimmed.starts_with("似的")
        || after_trimmed.starts_with("一般")
        || after_trimmed.starts_with('般')
    {
        // 单字“像/如”搭配紧贴后缀，或直接“触手般”
        if near_before.contains('像')
            || near_before.contains('如')
            || near_before.contains('似')
            || after_trimmed.starts_with('般')
            || after_trimmed.starts_with("似的")
        {
            return true;
        }
    }

    // 单字“像”紧接在命中词之前且后文出现“一样/似的/一般/般”
    if tail_chars(before_in_clause, 8).contains('像') && m.simile_after.is_match(after_in_clause) {
        return true;
    }

    false
}

/// 子句级非现实模态（假设 / 担心 / 防止 / 梦境 / 传闻）检测。
fn is_irrealis_in_clause(
    container: &str,
    clause_start: usize,
    before_in_clause: &str,
    after_in_clause: &str,
) -> bool {
    let m = matchers();
    if m.irrealis_before.is_match(tail_chars(before_in_clause, 28)) {
        return true;
    }
    if m.irrealis_after.is_match(head_chars(after_in_clause, 14)) {
        return true;
    }
    // 兼顾跨单个逗号的条件从句，如“前面结束。如果真有一天，他为了赏金出卖你”
    if clause_start > 0 && before_in_clause.chars().count() <= 14 {
        let raw_prev = tail_chars(&container[..clause_start], 32);
        let prev_chunk = match raw_prev.rfind(['。', '！', '!', '？', '?', '；', ';', '\n']) {
            Some(pos) => {
                &raw_prev[pos + raw_prev[pos..].chars().next().map_or(1, char::len_utf8)..]
            }
            None => raw_prev,
        };
        for cond in [
            "如果", "要是", "假如", "倘若", "若是", "万一", "做梦", "梦里", "听说", "传闻",
        ] {
            if prev_chunk.contains(cond) {
                return true;
            }
        }
    }
    false
}

/// 子句级否定检测（内置双重否定白名单如“不得不”“无不”）。
fn is_negated_in_clause(before_in_clause: &str, after_in_clause: &str) -> bool {
    let m = matchers();
    let near_before = tail_chars(before_in_clause, 16);

    if m.double_neg.is_match(near_before) {
        return false;
    }
    if m.neg_strong.is_match(near_before) {
        return true;
    }
    if m.neg_after.is_match(head_chars(after_in_clause, 8)) {
        return true;
    }

    // 短否定字（没/别/无/非/未）仅看紧邻前 4 字，且跳过常见非否定词（没错/无比/特别等）
    let immediate = tail_chars(before_in_clause, 4);
    if !immediate.is_empty()
        && !m
            .short_neg_whitelist
            .is_match(tail_chars(before_in_clause, 6))
        && immediate
            .chars()
            .any(|c| matches!(c, '没' | '别' | '无' | '非' | '未'))
    {
        return true;
    }

    false
}

fn parse_text_spans(text: &str) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    let mut dialogue_open: Option<(usize, char)> = None;
    let mut paren_open: Option<(usize, char)> = None;
    let mut saw_any_dialogue_open = false;

    let straight_quote_count = text.bytes().filter(|&b| b == b'"').count();
    let allow_straight_quote = straight_quote_count >= 2;
    let skip_brackets = is_chapter_title_line(text);

    for (byte_idx, c) in text.char_indices() {
        let next_idx = byte_idx + c.len_utf8();

        // 对话引号栈
        if let Some((start, expected_close)) = dialogue_open {
            if c == expected_close {
                spans.push(TextSpan {
                    start,
                    end: next_idx,
                    kind: SpanKind::Dialogue,
                });
                dialogue_open = None;
                continue;
            }
        } else {
            let open_pair = match c {
                '“' => Some('”'),
                '「' => Some('」'),
                '『' => Some('』'),
                '‘' => Some('’'),
                '"' if allow_straight_quote => Some('"'),
                _ => None,
            };
            if let Some(close_c) = open_pair {
                dialogue_open = Some((byte_idx, close_c));
                saw_any_dialogue_open = true;
                continue;
            }
            // 跨段对话的尾段（仅有闭合引号）
            if !saw_any_dialogue_open && matches!(c, '”' | '」' | '』') {
                spans.push(TextSpan {
                    start: 0,
                    end: next_idx,
                    kind: SpanKind::Dialogue,
                });
                saw_any_dialogue_open = true;
                continue;
            }
        }

        // 括号吐槽栈
        if !skip_brackets {
            if let Some((start, expected_close)) = paren_open {
                if c == expected_close {
                    spans.push(TextSpan {
                        start,
                        end: next_idx,
                        kind: SpanKind::Parenthetical,
                    });
                    paren_open = None;
                }
            } else {
                let open_pair = match c {
                    '（' => Some('）'),
                    '(' => Some(')'),
                    '【' => Some('】'),
                    _ => None,
                };
                if let Some(close_c) = open_pair {
                    paren_open = Some((byte_idx, close_c));
                }
            }
        }
    }

    // 跨段对话的首段（仅有开引号直至行尾）
    if let Some((start, _)) = dialogue_open {
        spans.push(TextSpan {
            start,
            end: text.len(),
            kind: SpanKind::Dialogue,
        });
    }
    if let Some((start, _)) = paren_open {
        spans.push(TextSpan {
            start,
            end: text.len(),
            kind: SpanKind::Parenthetical,
        });
    }

    spans
}

fn collect_outside_text(
    prev_para: &str,
    para: &str,
    next_para: &str,
    span_start: usize,
    span_end: usize,
) -> String {
    let mut out = String::new();
    let prev_tail = tail_chars(prev_para.trim(), 36);
    if !prev_tail.is_empty() {
        out.push_str(prev_tail);
        out.push(' ');
    }
    let before = tail_chars(&para[..span_start], 40);
    if !before.is_empty() {
        out.push_str(before);
        out.push(' ');
    }
    let after = head_chars(&para[span_end..], 40);
    if !after.is_empty() {
        out.push_str(after);
        out.push(' ');
    }
    let next_head = head_chars(next_para.trim(), 36);
    if !next_head.is_empty() {
        out.push_str(next_head);
    }
    out
}

fn enclosing_line_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let line_start = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[end..]
        .find('\n')
        .map(|rel| end + rel)
        .unwrap_or(text.len());
    (line_start, line_end)
}

fn is_clause_sep(c: char) -> bool {
    matches!(
        c,
        '，' | ','
            | '。'
            | '；'
            | ';'
            | '！'
            | '!'
            | '？'
            | '?'
            | '\n'
            | '“'
            | '”'
            | '「'
            | '」'
            | '『'
            | '』'
            | '（'
            | '）'
            | '('
            | ')'
    )
}

fn is_sentence_sep(c: char) -> bool {
    matches!(c, '。' | '！' | '!' | '？' | '?' | '\n')
}

fn extract_clause_bounds(text: &str, m_start: usize, m_end: usize) -> (usize, usize, &str) {
    let clause_start = text[..m_start]
        .char_indices()
        .rev()
        .find(|&(_, c)| is_clause_sep(c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);

    let clause_end = text[m_end..]
        .char_indices()
        .find(|&(_, c)| is_clause_sep(c))
        .map(|(rel, _)| m_end + rel)
        .unwrap_or(text.len());

    let punct_end = text[clause_end..]
        .char_indices()
        .take_while(|&(_, c)| matches!(c, '？' | '?' | '！' | '!' | '。' | '…' | '，' | ','))
        .last()
        .map(|(rel, c)| clause_end + rel + c.len_utf8())
        .unwrap_or(clause_end);

    (clause_start, clause_end, &text[clause_end..punct_end])
}

fn extract_sentence(text: &str, m_start: usize, m_end: usize) -> &str {
    let s_start = text[..m_start]
        .char_indices()
        .rev()
        .find(|&(_, c)| is_sentence_sep(c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);

    let s_end = text[m_end..]
        .char_indices()
        .find(|&(_, c)| is_sentence_sep(c))
        .map(|(rel, c)| m_end + rel + c.len_utf8())
        .unwrap_or(text.len());

    // 吸收紧随的复合标点（如 ？！）
    let extra_end = text[s_end..]
        .char_indices()
        .take_while(|&(_, c)| matches!(c, '？' | '?' | '！' | '!' | '”' | '」' | '』'))
        .last()
        .map(|(rel, c)| s_end + rel + c.len_utf8())
        .unwrap_or(s_end);

    &text[s_start..extra_end]
}

fn tail_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 || s.is_empty() {
        return "";
    }
    match s.char_indices().rev().nth(max_chars.saturating_sub(1)) {
        Some((idx, _)) => &s[idx..],
        None => s,
    }
}

fn head_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 || s.is_empty() {
        return "";
    }
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn slice_chars_before(s: &str, byte_pos: usize, max_chars: usize) -> &str {
    tail_chars(&s[..byte_pos], max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_ranges(text: &str, needles: &[&str]) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        for &n in needles {
            if let Some(pos) = text.find(n) {
                ranges.push((pos, pos + n.len()));
            }
        }
        ranges
    }

    #[test]
    fn filters_dialogue_banter_and_meta() {
        let para = "“得了吧，你以为这是什么触手调教的里番剧情啊？”林默翻了个白眼，没好气地吐槽道。";
        let ranges = find_ranges(para, &["触手", "调教"]);
        let r = assess_hit_reality("", para, "", &ranges, false);
        assert_eq!(r.kind, HitRealityKind::BanterOrNegation);
        assert!(!r.kind.is_real_content());
    }

    #[test]
    fn filters_parenthetical_inner_banter() {
        let para = "他看着递过来的合同，内心疯狂吐槽：（这该不会是变嫁套路吧？）";
        let ranges = find_ranges(para, &["变嫁"]);
        let r = assess_hit_reality("", para, "", &ranges, false);
        assert_eq!(r.kind, HitRealityKind::BanterOrNegation);
    }

    #[test]
    fn distinguishes_simile_direction() {
        let metaphor = "黑雾缠绕在脚踝上，简直像触手一样冰冷。";
        let r1 = assess_hit_reality("", metaphor, "", &find_ranges(metaphor, &["触手"]), false);
        assert_eq!(r1.kind, HitRealityKind::IrrealisOrMetaphor);

        let real_subject = "粗壮的触手像铁链一样缠住了他的脚踝。";
        let r2 = assess_hit_reality(
            "",
            real_subject,
            "",
            &find_ranges(real_subject, &["触手"]),
            false,
        );
        assert_eq!(r2.kind, HitRealityKind::Narration);
    }

    #[test]
    fn filters_hypothetical_fear_dream_and_negation_but_keeps_double_negation() {
        let fear = "他最怕被师兄为了赏金出卖，整夜提心吊胆。";
        let r_fear = assess_hit_reality("", fear, "", &find_ranges(fear, &["赏金", "出卖"]), false);
        assert_eq!(r_fear.kind, HitRealityKind::IrrealisOrMetaphor);

        let neg = "“我林某人绝不会背叛宗门！”";
        let r_neg = assess_hit_reality("", neg, "", &find_ranges(neg, &["背叛"]), false);
        assert_eq!(r_neg.kind, HitRealityKind::BanterOrNegation);

        let dbl_neg = "“为了活命，我不得不出卖你。”他低声说道。";
        let r_dbl = assess_hit_reality("", dbl_neg, "", &find_ranges(dbl_neg, &["出卖"]), false);
        assert_eq!(r_dbl.kind, HitRealityKind::FactualDialogue);
        assert!(r_dbl.kind.is_real_content());
    }

    #[test]
    fn drops_author_notes_and_keeps_factual_dialogue_and_narration() {
        let ps = "PS：推一本基友新书，白月光替身+追妻火葬场！";
        let r_ps = assess_hit_reality("", ps, "", &find_ranges(ps, &["替身", "追妻"]), true);
        assert_eq!(r_ps.kind, HitRealityKind::AuthorNote);

        let factual = "“没错，是我为了官府赏金出卖了你。”苏明冷冷承认。";
        let r_fac = assess_hit_reality(
            "",
            factual,
            "",
            &find_ranges(factual, &["赏金", "出卖"]),
            false,
        );
        assert_eq!(r_fac.kind, HitRealityKind::FactualDialogue);
        assert!(r_fac.kind.is_real_content());

        let narration = "三天后，苏明为了千两赏金，亲手将曾救过自己的林默出卖给了追兵。";
        let r_nar = assess_hit_reality(
            "",
            narration,
            "",
            &find_ranges(narration, &["赏金", "出卖"]),
            false,
        );
        assert_eq!(r_nar.kind, HitRealityKind::Narration);
        assert!(r_nar.kind.is_real_content());
    }
}
