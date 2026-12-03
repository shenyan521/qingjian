use novel_search::{ExclusionStrictness, assess_intro_reality, clean_book_stem};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// 从旁路 `books_app.jsonl` 复用加载的高纯度元数据（零正文拷贝，仅保留简介与标签）。
#[derive(Debug, Clone, Default)]
pub struct BookRichMeta {
    /// 对应 `books_app.jsonl` 中的 0-based 行号（供对齐现成 `book_vecs.f32.npy` 量化向量）。
    pub jsonl_row: Option<usize>,
    pub intro: String,
    pub intro_lower: String,
    pub tags: Vec<String>,
    pub xps: Vec<String>,
    pub tags_lower: Vec<String>,
    pub method: String,
    pub person: String,
    pub status: String,
    pub direction: Vec<String>,
}

impl BookRichMeta {
    pub fn is_empty(&self) -> bool {
        self.intro.is_empty()
            && self.tags.is_empty()
            && self.xps.is_empty()
            && self.method.is_empty()
            && self.direction.is_empty()
    }
}

#[derive(Deserialize)]
struct RawBookRow {
    #[serde(default)]
    name: String,
    #[serde(default)]
    rel_path: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    xps: Vec<String>,
    #[serde(default)]
    method: String,
    #[serde(default)]
    person: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    direction: Vec<String>,
    #[serde(default)]
    intro: String,
}

/// 临时查找表：仅在 `build_catalog` 期间存在，匹配完成后立刻释放内存。
#[derive(Default)]
pub struct MetadataLookup {
    rows: Vec<BookRichMeta>,
    by_rel: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

impl MetadataLookup {
    /// 自动探测书库附近是否存在现成 `books_app.jsonl` 并流式加载（不存在时静默返回空表）。
    pub fn load_near(library_root: &Path) -> Self {
        let Some(path) = discover_books_jsonl(library_root) else {
            return Self::default();
        };
        Self::load_from_file(&path).unwrap_or_default()
    }

    pub fn load_from_file(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let reader = BufReader::new(file);
        let mut lookup = Self::default();

        for (raw_line_idx, line) in reader.lines().enumerate() {
            let Ok(line) = line else {
                continue;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<RawBookRow>(trimmed) else {
                continue;
            };

            let mut tags_lower: Vec<String> = Vec::with_capacity(
                row.tags.len()
                    + row.xps.len()
                    + row.direction.len()
                    + usize::from(!row.method.is_empty()),
            );
            for t in row
                .tags
                .iter()
                .chain(row.xps.iter())
                .chain(row.direction.iter())
            {
                let low = t.to_ascii_lowercase();
                if !low.is_empty() && !tags_lower.contains(&low) {
                    tags_lower.push(low);
                }
            }
            if !row.method.is_empty() {
                let low = row.method.to_ascii_lowercase();
                if !tags_lower.contains(&low) {
                    tags_lower.push(low);
                }
            }

            let meta = BookRichMeta {
                jsonl_row: Some(raw_line_idx),
                intro_lower: row.intro.to_ascii_lowercase(),
                intro: row.intro,
                tags: row.tags,
                xps: row.xps,
                tags_lower,
                method: row.method,
                person: row.person,
                status: row.status,
                direction: row.direction,
            };

            let idx = lookup.rows.len();
            lookup.rows.push(meta);

            if !row.rel_path.is_empty() {
                lookup
                    .by_rel
                    .entry(normalize_rel(&row.rel_path))
                    .or_insert(idx);
            }
            for f in &row.files {
                if !f.is_empty() {
                    lookup.by_rel.entry(normalize_rel(f)).or_insert(idx);
                }
            }
            let clean = clean_book_stem(Path::new(&row.name)).to_ascii_lowercase();
            if !clean.is_empty() {
                lookup.by_name.entry(clean).or_insert(idx);
            }
        }

        Some(lookup)
    }

    pub fn match_book(&self, rel: &str, name_lower: &str) -> Option<BookRichMeta> {
        if self.rows.is_empty() {
            return None;
        }
        let norm = normalize_rel(rel);
        if let Some(&idx) = self.by_rel.get(&norm) {
            return Some(self.rows[idx].clone());
        }
        // 剥离最多 2 层外包装目录后再次尝试路径精确匹配
        let mut rest = norm.as_str();
        for _ in 0..2 {
            let Some((_, tail)) = rest.split_once('/') else {
                break;
            };
            if let Some(&idx) = self.by_rel.get(tail) {
                return Some(self.rows[idx].clone());
            }
            rest = tail;
        }
        self.by_name
            .get(name_lower)
            .map(|&idx| self.rows[idx].clone())
    }
}

fn discover_books_jsonl(library_root: &Path) -> Option<PathBuf> {
    let mut bases = vec![library_root.to_path_buf()];
    if let Some(p) = library_root.parent() {
        bases.push(p.to_path_buf());
        if let Some(gp) = p.parent() {
            bases.push(gp.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        bases.push(dir.to_path_buf());
        if let Some(p) = dir.parent() {
            bases.push(p.to_path_buf());
            if let Some(gp) = p.parent() {
                bases.push(gp.to_path_buf());
            }
        }
    }

    let mut roots = Vec::new();
    for b in bases {
        for sub in [
            b.clone(),
            b.join("_青简"),
            b.join("青简便携版").join("_青简"),
            b.join("完整版5.0搜索工具_(密码_TSF5)"),
            b.join("5.0整合包10合一(密码_TSF5)")
                .join("完整版5.0搜索工具_(密码_TSF5)"),
            b.join("5.0整合包10合一(密码_TSF5)")
                .join("5.0整合包10合一(密码_TSF5)")
                .join("完整版5.0搜索工具_(密码_TSF5)"),
        ] {
            if !roots.contains(&sub) {
                roots.push(sub);
            }
        }
    }

    roots
        .into_iter()
        .flat_map(|r| {
            [
                r.join("books_app.jsonl"),
                r.join("data").join("books_app.jsonl"),
            ]
        })
        .find(|p| p.is_file())
}

/// 围绕简介中命中的关键词截取最多 ~180 字的展示片段，避免关键词落在后半段被截断看不到。
pub fn extract_intro_match_excerpt(
    intro: &str,
    intro_lower: &str,
    terms_lower: &[String],
    filter_banter: bool,
) -> Option<String> {
    if intro.is_empty() {
        return None;
    }
    let mut best_byte: Option<usize> = None;
    for term in terms_lower {
        if term.is_empty() {
            continue;
        }
        let mut from = 0usize;
        while let Some(rel) = intro_lower[from..].find(term.as_str()) {
            let abs_s = from + rel;
            let abs_e = abs_s + term.len();
            let ok = if !filter_banter {
                true
            } else if abs_e <= intro.len()
                && intro.is_char_boundary(abs_s)
                && intro.is_char_boundary(abs_e)
            {
                assess_intro_reality(intro, &[(abs_s, abs_e)])
                    .kind
                    .is_real_content()
            } else {
                true
            };
            if ok {
                best_byte = Some(best_byte.map_or(abs_s, |old| old.min(abs_s)));
                break;
            }
            from = abs_e;
        }
    }

    let chars: Vec<(usize, char)> = intro.char_indices().collect();
    if chars.len() <= 180 {
        return Some(intro.to_string());
    }
    let focus_byte = best_byte.unwrap_or(0);
    let focus_char = chars
        .partition_point(|&(b, _)| b < focus_byte)
        .min(chars.len().saturating_sub(1));
    let mut start = focus_char.saturating_sub(50);
    let end = (start + 180).min(chars.len());
    if end - start < 180 {
        start = end.saturating_sub(180);
    }
    let start_b = chars[start].0;
    let end_b = if end < chars.len() {
        chars[end].0
    } else {
        intro.len()
    };
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(intro[start_b..end_b].trim());
    if end < chars.len() {
        out.push('…');
    }
    Some(out)
}

fn normalize_rel(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

/// 在简介中核验单个正向词是否真实命中（开启抗吐槽时过滤“无背叛/没有触手”等否定说明）。
pub fn intro_matches_term(
    intro: &str,
    intro_lower: &str,
    term_lower: &str,
    filter_banter: bool,
) -> bool {
    if intro.is_empty() || term_lower.is_empty() {
        return false;
    }
    if !filter_banter {
        return intro_lower.contains(term_lower);
    }

    // 扫描简介中每一处出现，任意一处为真实肯定描述即命中
    let mut search_from = 0usize;
    let mut found_any = false;
    while let Some(rel) = intro_lower[search_from..].find(term_lower) {
        let abs_start = search_from + rel;
        let abs_end = abs_start + term_lower.len();
        found_any = true;
        if abs_end <= intro.len()
            && intro.is_char_boundary(abs_start)
            && intro.is_char_boundary(abs_end)
        {
            if assess_intro_reality(intro, &[(abs_start, abs_end)])
                .kind
                .is_real_content()
            {
                return true;
            }
        } else {
            // 极少数 ASCII 大小写折叠字节长不同时的安全回退
            return true;
        }
        search_from = abs_end;
    }
    let _ = found_any;
    false
}

/// 检查书籍元数据（书名、路径、标签、XP、简介）是否命中排除词。
pub fn meta_matches_exclusion(
    name_lower: &str,
    rel_lower: &str,
    meta: &BookRichMeta,
    term_lower: &str,
    strictness: ExclusionStrictness,
) -> bool {
    if name_lower.contains(term_lower) || rel_lower.contains(term_lower) {
        return true;
    }
    if meta
        .tags_lower
        .iter()
        .any(|t| t == term_lower || t.contains(term_lower))
    {
        return true;
    }
    let filter_banter = strictness == ExclusionStrictness::PlotOnly;
    intro_matches_term(&meta.intro, &meta.intro_lower, term_lower, filter_banter)
}

/// 精简内置题材预设与常见风险分组（直接移植自原词表，体积 < 10KB，零外部依赖）。
pub fn builtin_presets_json() -> Value {
    json!({
        "categories": [
            { "id": "world", "label": "题材世界观" },
            { "id": "trope", "label": "流派与设定" },
            { "id": "ts_route", "label": "路线与视角" }
        ],
        "presets": [
            { "id": "xiuxian", "category": "world", "label": "修仙/仙侠", "keywords": ["修仙", "仙侠", "修真", "宗门", "金丹", "元婴"] },
            { "id": "xihuan", "category": "world", "label": "西幻/奇幻", "keywords": ["西幻", "魔法", "精灵", "勇者", "魔王", "异世界"] },
            { "id": "xuanhuan", "category": "world", "label": "玄幻/高武", "keywords": ["玄幻", "高武", "异能", "灵气复苏", "武道"] },
            { "id": "wuxia", "category": "world", "label": "武侠/江湖", "keywords": ["武侠", "江湖", "门派", "剑法", "内功"] },
            { "id": "urban", "category": "world", "label": "都市/现代", "keywords": ["都市", "现代", "日常", "职场", "豪门"] },
            { "id": "campus", "category": "world", "label": "校园/学院", "keywords": ["校园", "学院", "高中", "大学", "学姐"] },
            { "id": "scifi", "category": "world", "label": "科幻/星际", "keywords": ["科幻", "赛博", "星际", "机甲", "人工智能"] },
            { "id": "apocalypse", "category": "world", "label": "末世/丧尸", "keywords": ["末世", "丧尸", "废土", "求生", "避难所"] },
            { "id": "weird", "category": "world", "label": "诡异/克苏鲁", "keywords": ["诡异", "克苏鲁", "灵异", "规则怪谈", "民俗"] },
            { "id": "game", "category": "world", "label": "网游/游戏", "keywords": ["网游", "全息", "副本", "第四天灾", "玩家"] },
            { "id": "history", "category": "world", "label": "历史/古风", "keywords": ["历史", "古风", "权谋", "朝堂", "宫斗"] },
            { "id": "system", "category": "trope", "label": "系统/金手指", "keywords": ["系统", "面板", "任务", "签到", "抽卡"] },
            { "id": "rebirth", "category": "trope", "label": "穿越/重生", "keywords": ["穿越", "重生", "转生", "魂穿", "轮回"] },
            { "id": "bianbai", "category": "ts_route", "label": "变百/百合", "keywords": ["变百", "百合", "贴贴", "姐妹"] },
            { "id": "biandan", "category": "ts_route", "label": "变单/无CP", "keywords": ["变单", "单身", "无CP", "事业线"] },
            { "id": "bianjia", "category": "ts_route", "label": "变嫁/嫁人", "keywords": ["变嫁", "嫁人", "恋爱"] }
        ]
    })
}

pub fn builtin_conflicts_json() -> Value {
    json!({
        "groups": [
            { "id": "ntr", "label": "NTR/绿帽/出轨", "severity": "high", "keywords": ["NTR", "绿帽", "出轨", "寝取", "牛头人"] },
            { "id": "bianjia", "label": "变嫁/嫁人", "severity": "high", "keywords": ["变嫁", "嫁人", "嫁男"] },
            { "id": "baihe_break", "label": "百合破裂", "severity": "high", "keywords": ["百合破裂", "破百", "拆百", "变破"] },
            { "id": "heavy_gore", "label": "重口/猎奇", "severity": "high", "keywords": ["重口", "猎奇", "排泄", "肢解", "剥皮"] },
            { "id": "cidiao", "label": "恶堕/调教", "severity": "medium", "keywords": ["恶堕", "雌堕", "调教", "奴化"] },
            { "id": "mindcontrol", "label": "洗脑/催眠", "severity": "medium", "keywords": ["洗脑", "催眠", "认知修改"] },
            { "id": "monster_tentacle", "label": "触手/异种", "severity": "medium", "keywords": ["触手", "异种", "兽交", "产卵"] },
            { "id": "tragedy", "label": "悲剧/虐主", "severity": "medium", "keywords": ["悲剧", "虐主", "致郁", "精神崩坏"] }
        ],
        "prefs": { "mode": "show", "blocked_groups": [], "custom_excludes": [], "strict_body_exclude": false },
        "topics": builtin_presets_json()
    })
}

pub fn topic_preset_keywords(topic_id: &str) -> &'static [&'static str] {
    match topic_id {
        "xiuxian" => &["修仙", "仙侠", "修真", "宗门", "金丹", "元婴"],
        "xihuan" => &["西幻", "魔法", "精灵", "勇者", "魔王", "异世界"],
        "xuanhuan" => &["玄幻", "高武", "异能", "灵气复苏", "武道"],
        "wuxia" => &["武侠", "江湖", "门派", "剑法", "内功"],
        "urban" => &["都市", "现代", "日常", "职场", "豪门"],
        "campus" => &["校园", "学院", "高中", "大学", "学姐"],
        "scifi" => &["科幻", "赛博", "星际", "机甲", "人工智能"],
        "apocalypse" => &["末世", "丧尸", "废土", "求生", "避难所"],
        "weird" => &["诡异", "克苏鲁", "灵异", "规则怪谈", "民俗"],
        "game" => &["网游", "全息", "副本", "第四天灾", "玩家"],
        "history" => &["历史", "古风", "权谋", "朝堂", "宫斗"],
        "system" => &["系统", "面板", "任务", "签到", "抽卡"],
        "rebirth" => &["穿越", "重生", "转生", "魂穿", "轮回"],
        "bianbai" => &["变百", "百合", "贴贴", "姐妹"],
        "biandan" => &["变单", "单身", "无cp", "事业线"],
        "bianjia" => &["变嫁", "嫁人", "恋爱"],
        _ => &[],
    }
}

pub fn risk_group_keywords(group_id: &str) -> &'static [&'static str] {
    match group_id {
        "ntr" => &["ntr", "绿帽", "出轨", "寝取", "牛头人"],
        "bianjia" => &["变嫁", "嫁人", "嫁男"],
        "baihe_break" => &["百合破裂", "破百", "拆百", "变破"],
        "heavy_gore" => &["重口", "猎奇", "排泄", "肢解", "剥皮"],
        "cidiao" => &["恶堕", "雌堕", "调教", "奴化"],
        "mindcontrol" => &["洗脑", "催眠", "认知修改"],
        "monster_tentacle" => &["触手", "异种", "兽交", "产卵"],
        "tragedy" => &["悲剧", "虐主", "致郁", "精神崩坏"],
        _ => &[],
    }
}
