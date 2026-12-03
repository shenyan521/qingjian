use novel_search::{ConceptGroup, NovelSearchEngine};
use std::collections::HashSet;

/// 网文 / 剧情高纯度同义词簇（严格限定为真正近义表达，避免混淆不同人物关系或无关题材）。
const SYNONYM_CLUSTERS: &[&[&str]] = &[
    &["背叛", "出卖", "告密", "反水", "卖主"],
    &["变身", "性转", "娘化", "变女"],
    &["洗脑", "催眠", "精神控制", "魅惑"],
    &["堕落", "沉沦", "恶堕"],
    &["失忆", "失去记忆", "忘记过去", "记忆丧失"],
    &["黑化", "病娇", "偏执", "疯批"],
    &["女装", "伪娘", "男扮女装"],
    &["修仙", "修真"],
    &["重生", "穿越", "转生", "魂穿", "穿书"],
    &["退婚", "悔婚", "解除婚约"],
    &["复仇", "报仇", "雪恨", "寻仇"],
    &["囚禁", "软禁", "关押", "禁锢"],
    &["救人", "相救", "搭救", "救命", "救助"],
    &["欺骗", "骗局", "谎言", "蒙骗"],
    &["附身", "夺舍"],
    &["无敌", "碾压", "横推"],
    &["种田", "基建"],
    &["校园", "学院"],
    &["闺蜜", "挚友", "好姐妹"],
    &["攻略", "追求", "倒追"],
    &["末日", "末世", "丧尸"],
    &["机甲", "战甲"],
    &["调教", "驯化", "驯服"],
    &["暗恋", "单恋"],
    &["替嫁", "代嫁"],
    &["换身", "互换身体", "灵魂互换"],
    &["傲娇", "口是心非"],
    &["青梅竹马", "发小"],
    &["契约", "誓约"],
    &["虐恋", "虐心"],
    &["甜宠", "甜文", "发糖"],
    &["系统", "金手指"],
    &["反派", "恶役"],
    &["悬赏", "赏金"],
    &["追杀", "刺杀", "暗杀"],
    &["触手", "魔触"],
    &["奴隶", "奴役", "项圈"],
    &["发情", "催情", "春药", "媚药"],
    &["怀孕", "有孕", "生子"],
];

/// 内置常见剧情实体与动作词表（与实时书库标签/XP 并集后用于最长词优先匹配）。
const CORE_PLOT_VOCAB: &[&str] = &[
    "美少女",
    "少女",
    "少年",
    "男生",
    "女生",
    "女人",
    "男人",
    "女孩",
    "男孩",
    "校花",
    "学姐",
    "学妹",
    "师姐",
    "师妹",
    "师兄",
    "师弟",
    "师尊",
    "师父",
    "老师",
    "女帝",
    "魔女",
    "圣女",
    "公主",
    "皇后",
    "女王",
    "总裁",
    "御姐",
    "萝莉",
    "大小姐",
    "室友",
    "同桌",
    "前女友",
    "未婚妻",
    "剑客",
    "魔尊",
    "宗门",
    "身体",
    "灵魂",
    "记忆",
    "力量",
    "秘密",
    "阴谋",
    "陷阱",
    "婚约",
    "强行",
    "被迫",
    "偷偷",
    "意外",
    "重伤",
    "昏迷",
    "反杀",
    "逆袭",
    "打脸",
    "改造",
    "身份",
    "日常",
    "搞笑",
    "轻松",
    "治愈",
    "悬疑",
    "推理",
    "权谋",
    "宫斗",
    "宅斗",
    "职场",
    "商战",
    "网游",
    "电竞",
    "直播",
    "娱乐圈",
    "克苏鲁",
    "诡异",
    "灵异",
    "修罗场",
    "火葬场",
    "变嫁",
    "变百",
    "百合",
    "单身",
    "后宫",
    "受伤",
];

/// 口语连接词与无区分度泛词（长句分词时优先跳过，不作为必搜关键词）。
const FILLER_WORDS: &[&str] = &[
    "主角", "男主", "女主", "某人", "自己", "别人", "对方", "一个", "某个", "这个", "那个", "本来",
    "原来", "后来", "结果", "因为", "所以", "但是", "不过", "而且", "并且", "或者", "虽然", "哪怕",
    "甚至", "居然", "竟然", "已经", "还是", "还有", "可以", "能够", "想要", "希望", "觉得", "知道",
    "发现", "开始", "变成", "成为", "为了", "时候", "什么", "怎么", "故事", "小说", "里面", "剧情",
    "一直", "特别", "非常", "好像", "大概", "完全", "然后", "之后", "之前", "只是", "就是", "不是",
    "没有", "不要", "不能", "不会", "应该", "必须", "如果", "假如", "要是", "似乎", "仿佛", "其实",
    "最后", "终于", "突然", "从而", "于是", "接着", "同时", "一起", "所有", "一些", "很多", "十分",
];

#[inline]
fn is_cjk(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
}

#[inline]
fn is_stop_char(c: char) -> bool {
    matches!(
        c,
        '的' | '了'
            | '着'
            | '过'
            | '在'
            | '是'
            | '和'
            | '与'
            | '把'
            | '被'
            | '给'
            | '向'
            | '从'
            | '到'
            | '后'
            | '前'
            | '里'
            | '中'
            | '却'
            | '又'
            | '再'
            | '才'
            | '就'
            | '也'
            | '都'
            | '很'
            | '将'
            | '还'
            | '个'
            | '名'
            | '位'
            | '种'
            | '这'
            | '那'
            | '他'
            | '她'
            | '它'
            | '我'
            | '你'
            | '其'
            | '某'
            | '每'
            | '各'
            | '些'
            | '么'
            | '吗'
            | '呢'
            | '吧'
            | '啊'
            | '呀'
            | '嘛'
            | '去'
            | '来'
            | '做'
            | '让'
            | '叫'
            | '说'
            | '看'
    )
}

/// 返回某关键词的同义/近义词列表（不含自身）。
pub fn lookup_synonyms(term: &str) -> Vec<&'static str> {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for cluster in SYNONYM_CLUSTERS {
        if cluster.contains(&trimmed) {
            for &word in *cluster {
                if word != trimmed && !out.contains(&word) {
                    out.push(word);
                }
            }
        }
    }
    out
}

/// 构建已知领域词典（书库标签/XP + 同义词库 + 常见剧情词）。
pub fn build_domain_vocab(catalog_tags: &HashSet<String>) -> HashSet<String> {
    let mut vocab = HashSet::with_capacity(catalog_tags.len() + 256);
    for t in catalog_tags {
        let len = t.chars().count();
        if (2..=4).contains(&len) && t.chars().all(is_cjk) {
            vocab.insert(t.clone());
        }
    }
    for cluster in SYNONYM_CLUSTERS {
        for &w in *cluster {
            vocab.insert(w.to_string());
        }
    }
    for &w in CORE_PLOT_VOCAB {
        vocab.insert(w.to_string());
    }
    vocab
}

/// 智能提取查询关键词：
/// - 短词（≤3 字）保留原词；
/// - 无标点长句（≥4 个汉字）使用「书库词典 + 虚词剔除 + `dict.fst` 双字结合紧密度最优 DP」切出真实关键词，
///   彻底避免机械 2 字硬切导致的错位乱词。
pub fn extract_smart_keywords(
    pos_terms: &[String],
    vocab: &HashSet<String>,
    engine: Option<&NovelSearchEngine>,
) -> Vec<String> {
    let mut raw_extracted: Vec<String> = Vec::new();
    let filler_set: HashSet<&str> = FILLER_WORDS.iter().copied().collect();

    for term in pos_terms {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cjk_count = trimmed.chars().filter(|&c| is_cjk(c)).count();
        if cjk_count < 4 {
            if !raw_extracted.iter().any(|x| x == trimmed) {
                raw_extracted.push(trimmed.to_string());
            }
            continue;
        }

        // 若整个 4 字词本身就在已知词典或同义词表中（如“精神控制”、“青梅竹马”、“解除婚约”），直接保留
        if cjk_count <= 4 && vocab.contains(trimmed) {
            if !raw_extracted.iter().any(|x| x == trimmed) {
                raw_extracted.push(trimmed.to_string());
            }
            continue;
        }

        // 将连续汉字段与非汉字段（如英文缩写 TSF/NTR）分开处理
        let mut cjk_run: Vec<char> = Vec::new();
        let mut ascii_run = String::new();
        for c in trimmed.chars() {
            if is_cjk(c) {
                if !ascii_run.is_empty() {
                    let s = std::mem::take(&mut ascii_run);
                    if s.len() >= 2 && !raw_extracted.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                        raw_extracted.push(s);
                    }
                }
                cjk_run.push(c);
            } else if c.is_ascii_alphanumeric() {
                if !cjk_run.is_empty() {
                    let segs = segment_cjk_run_dp(&cjk_run, vocab, &filler_set, engine);
                    for s in segs {
                        if !raw_extracted.contains(&s) {
                            raw_extracted.push(s);
                        }
                    }
                    cjk_run.clear();
                }
                ascii_run.push(c);
            } else {
                if !ascii_run.is_empty() {
                    let s = std::mem::take(&mut ascii_run);
                    if s.len() >= 2 && !raw_extracted.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                        raw_extracted.push(s);
                    }
                }
                if !cjk_run.is_empty() {
                    let segs = segment_cjk_run_dp(&cjk_run, vocab, &filler_set, engine);
                    for s in segs {
                        if !raw_extracted.contains(&s) {
                            raw_extracted.push(s);
                        }
                    }
                    cjk_run.clear();
                }
            }
        }
        if !ascii_run.is_empty()
            && ascii_run.len() >= 2
            && !raw_extracted
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&ascii_run))
        {
            raw_extracted.push(ascii_run);
        }
        if !cjk_run.is_empty() {
            let segs = segment_cjk_run_dp(&cjk_run, vocab, &filler_set, engine);
            for s in segs {
                if !raw_extracted.contains(&s) {
                    raw_extracted.push(s);
                }
            }
        }
    }

    // 当存在非停用词的实体关键词时，剔除混入的纯停用词（若全是停用词则保留原样避免空查询）
    let non_filler: Vec<String> = raw_extracted
        .iter()
        .filter(|t| !filler_set.contains(t.as_str()))
        .cloned()
        .collect();
    if non_filler.is_empty() {
        raw_extracted
    } else {
        non_filler
    }
}

/// 最优动态规划中文切词：融合已知词典、虚词跳过、单字虚词跳过与全库 `dict.fst` 双字结合紧密度（PMI + Simpson）。
fn segment_cjk_run_dp(
    chars: &[char],
    vocab: &HashSet<String>,
    filler_set: &HashSet<&str>,
    engine: Option<&NovelSearchEngine>,
) -> Vec<String> {
    let n = chars.len();
    if n < 2 {
        return Vec::new();
    }
    if n <= 3 {
        let s: String = chars.iter().collect();
        return if filler_set.contains(s.as_str()) {
            Vec::new()
        } else {
            vec![s]
        };
    }

    // dp[i] = (最高分, 上一步位置, 该步是否产出词)
    let mut dp: Vec<(f64, usize, bool)> = vec![(f64::NEG_INFINITY, 0, false); n + 1];
    dp[0] = (0.0, 0, false);

    // 预计算相邻双字紧密度，避免重复查锁
    let mut coh: Vec<f64> = Vec::with_capacity(n.saturating_sub(1));
    for i in 0..n - 1 {
        let score = engine
            .map(|e| e.bigram_cohesion(chars[i], chars[i + 1]))
            .unwrap_or(0.5);
        coh.push(score);
    }

    for i in 1..=n {
        // 1. 单字跳过：停用虚字（的/了/被/个/还）零代价跳过；普通孤字微弱惩罚以防错位偏移
        let skip_penalty = if is_stop_char(chars[i - 1]) {
            0.05
        } else {
            -0.35
        };
        let cand_skip = dp[i - 1].0 + skip_penalty;
        if cand_skip > dp[i].0 {
            dp[i] = (cand_skip, i - 1, false);
        }

        // 2. 尝试长度为 2..=4 的词项或虚词
        for len in 2..=4usize {
            if i < len {
                break;
            }
            let start = i - len;
            let word: String = chars[start..i].iter().collect();

            if filler_set.contains(word.as_str()) {
                // 已知口语连接/泛词：给正分鼓励完整吃掉，但不产出关键词
                let sc = dp[start].0 + 2.4 + (len as f64) * 0.2;
                if sc > dp[i].0 {
                    dp[i] = (sc, start, false);
                }
                continue;
            }

            if vocab.contains(&word) {
                let sc = dp[start].0 + 5.5 + (len as f64) * 0.6;
                if sc > dp[i].0 {
                    dp[i] = (sc, start, true);
                }
                continue;
            }

            // 未登录词：仅当不含停用虚字且语料双字紧密度为正时由 PMI+Simpson 识别
            if len == 2 && !is_stop_char(chars[start]) && !is_stop_char(chars[start + 1]) {
                let c_score = coh[start];
                // 紧密度 > 0.25 才认为是有效双字词（跨词界杂音通常 < 0.05 或 -2.0）
                if c_score > 0.25 {
                    let sc = dp[start].0 + c_score;
                    if sc > dp[i].0 {
                        dp[i] = (sc, start, true);
                    }
                }
            } else if len == 3
                && !is_stop_char(chars[start])
                && !is_stop_char(chars[start + 1])
                && !is_stop_char(chars[start + 2])
            {
                let c1 = coh[start];
                let c2 = coh[start + 1];
                if c1 > 0.6 && c2 > 0.6 {
                    let sc = dp[start].0 + (c1 + c2) * 0.6 + 0.8;
                    if sc > dp[i].0 {
                        dp[i] = (sc, start, true);
                    }
                }
            }
        }
    }

    // 回溯提取最优词序列
    let mut tokens = Vec::new();
    let mut cur = n;
    while cur > 0 {
        let (_, prev, emit) = dp[cur];
        if emit && prev < cur {
            let word: String = chars[prev..cur].iter().collect();
            tokens.push(word);
        }
        if prev >= cur {
            break;
        }
        cur = prev;
    }
    tokens.reverse();

    // 极端回退（如 4 字新造专名在当前小库里紧密度全为负）：保留去虚字后的 2 字切分避免空结果
    if tokens.is_empty() {
        let clean: Vec<char> = chars
            .iter()
            .copied()
            .filter(|&c| !is_stop_char(c))
            .collect();
        let mut idx = 0usize;
        while idx + 2 <= clean.len() {
            let w: String = clean[idx..idx + 2].iter().collect();
            if !filler_set.contains(w.as_str()) {
                tokens.push(w);
            }
            idx += 2;
        }
    }

    tokens
}

/// 规划好的加权概念组检索方案（结合实时 IDF 稀有度、同义词扩展与部分命中门槛）。
#[derive(Debug, Clone)]
pub struct ConceptSearchPlan {
    pub groups: Vec<ConceptGroup>,
    pub min_groups: usize,
    pub min_idf_ratio: f64,
    pub has_synonym_expansion: bool,
    pub all_highlight_terms: Vec<String>,
}

/// 根据提取出的关键词和实时全库 DF/IDF 构建概念组检索计划：
/// - 稀有词自动获得高 IDF 权重，高频泛词自动降权为可选加分词；
/// - 按 IDF 降序保留最多 8 个核心概念组（不再按出现顺序盲目截断）；
/// - 自动挂载网文高纯度同义词，并计算合理的「最少命中组数 + 最少 IDF 占比」门槛。
pub fn plan_weighted_concepts(
    keywords: &[String],
    engine: &NovelSearchEngine,
    include_synonyms: bool,
) -> ConceptSearchPlan {
    let total_books = engine.total_active_books().max(1) as f64;
    let mut raw_groups: Vec<(ConceptGroup, u64)> = Vec::new();
    let mut seen_variants: HashSet<String> = HashSet::new();
    let mut has_synonym_expansion = false;

    for kw in keywords {
        let trimmed = kw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if seen_variants.contains(&low) {
            continue;
        }

        let mut variants = vec![trimmed.to_string()];
        seen_variants.insert(low);

        if include_synonyms {
            for syn in lookup_synonyms(trimmed).into_iter().take(4) {
                let syn_low = syn.to_ascii_lowercase();
                if !seen_variants.contains(&syn_low) {
                    seen_variants.insert(syn_low);
                    variants.push(syn.to_string());
                    has_synonym_expansion = true;
                }
            }
        }

        // 用主词全库 DF 计算实时 IDF；若主词 DF==0 且同义词有命中，则取首个命中同义词的 DF
        let primary_df = engine.term_doc_freq(trimmed);
        let eff_df = if primary_df > 0 {
            primary_df
        } else {
            variants
                .iter()
                .skip(1)
                .map(|v| engine.term_doc_freq(v))
                .find(|&d| d > 0)
                .unwrap_or(0)
        };

        let mut idf = ((total_books + 1.0) / (eff_df as f64 + 1.0)).ln() + 1.0;
        // 超过 60% 书籍都出现的极高频泛词（仅在书库 >= 20 本时生效）降权为可选加分词
        if total_books >= 20.0 && (eff_df as f64) / total_books > 0.60 {
            idf *= 0.45;
        }

        raw_groups.push((
            ConceptGroup {
                variants,
                idf_weight: idf,
            },
            eff_df,
        ));
    }

    // 多词/长句（>= 3 个概念组）中，全库 DF == 0 的词无法被任何书命中：
    // 若其余有效词 >= 2 个，自动忽略 0 命中死词，防止其虚高拉大 total_idf 误杀真正核心词命中的书；
    // 若有效词不足 2 个，则仍保留死词，避免仅凭单个高频泛词乱召回无关书籍。
    let live_count = raw_groups.iter().filter(|(_, df)| *df > 0).count();
    let mut groups: Vec<ConceptGroup> = if raw_groups.len() >= 3 && live_count >= 2 {
        raw_groups
            .into_iter()
            .filter(|(_, df)| *df > 0)
            .map(|(g, _)| g)
            .collect()
    } else {
        raw_groups.into_iter().map(|(g, _)| g).collect()
    };

    // 按稀有度（IDF）降序挑选最多 8 个核心概念组，不因词排在句尾而被丢弃
    groups.sort_by(|a, b| b.idf_weight.total_cmp(&a.idf_weight));
    groups.truncate(8);

    let m = groups.len();
    let (min_groups, min_idf_ratio) = match m {
        0 => (0, 1.0),
        1 => (1, 0.50),
        2 => (2, 0.70),
        3 => (2, 0.58),
        _ => (2.max(m.div_ceil(2)), 0.56),
    };

    let mut all_highlight_terms = Vec::new();
    for g in &groups {
        for v in &g.variants {
            if !all_highlight_terms.contains(v) {
                all_highlight_terms.push(v.clone());
            }
        }
    }

    ConceptSearchPlan {
        groups,
        min_groups,
        min_idf_ratio,
        has_synonym_expansion,
        all_highlight_terms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_unpunctuated_long_chinese_sentence_without_off_by_one_gibberish() {
        let vocab = build_domain_vocab(&HashSet::new());
        let sentence = vec!["主角本来是个男生后来因为意外变成美少女还被闺蜜攻略了".to_string()];
        let kws = extract_smart_keywords(&sentence, &vocab, None);
        assert!(kws.contains(&"美少女".to_string()), "got: {kws:?}");
        assert!(kws.contains(&"闺蜜".to_string()), "got: {kws:?}");
        assert!(kws.contains(&"攻略".to_string()), "got: {kws:?}");
        assert!(!kws.contains(&"个男".to_string()), "got: {kws:?}");
        assert!(!kws.contains(&"本来".to_string()), "got: {kws:?}");
        assert!(!kws.contains(&"生后".to_string()), "got: {kws:?}");
    }

    #[test]
    fn resolves_curated_synonyms_bidirectionally() {
        let syns = lookup_synonyms("背叛");
        assert!(syns.contains(&"出卖"));
        assert!(syns.contains(&"告密"));
        let rev = lookup_synonyms("催眠");
        assert!(rev.contains(&"洗脑"));
    }
}
