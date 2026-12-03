use crate::charset::{extract_query_keys, pack_bigram_key, pack_unigram_key, split_query_terms};
use crate::indexer::{unpack_posting_ref, NovelSearchEngine};
use crate::manifest::BookMeta;
use crate::query::{
    parse_query, ExclusionStrictness, ParsedQuery, DEFAULT_SCENE_WINDOW_CHARS, MAX_WINDOW_CHARS,
    MIN_WINDOW_CHARS,
};
use crate::reality::{assess_hit_reality, HitRealityKind, RealityAssessment};
use aho_corasick::{AhoCorasick, AhoCorasickBuilder};
use anyhow::{Context, Result};
use encoding_rs::GB18030;
use memchr::{memchr, memmem, memrchr};
use memmap2::Mmap;
use rayon::prelude::*;
use roaring::RoaringBitmap;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// 返回片段自然段的最大字符数限制。
pub const MAX_SNIPPET_CHARS: usize = 200;

/// 多词近距离跨句片段允许的最大字符数。
const MAX_MULTI_SNIPPET_CHARS: usize = 240;

/// 向上回溯查找最近章节标题的最大扫描字节数（32KB）。
pub const CHAPTER_BACKTRACK_BYTES: usize = 32 * 1024;

/// GB18030 命中窗口最小前后解码半径（512 字节）。
const GB18030_WINDOW_RADIUS: usize = 512;

/// 尝试扩展至完整自然段时的单侧最大回看/前看字节数。
const PARAGRAPH_EXTEND_LIMIT: usize = 2048;

/// 单本书精扫时最多检验的候选场景窗口数（兼顾百万字长书耗时与防首处吐槽）。
const MAX_SAMPLED_WINDOWS_PER_BOOK: usize = 24;

/// 单本书在收集到足量高置信真实叙事命中后即可早停。
const EARLY_STOP_REAL_HITS: usize = 3;

/// 多词匹配模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProximityMode {
    /// 默认：多词须落在同一场景窗口内（默认 300 字）
    SceneWindow,
    /// 全书共现（可跨章匹配）
    WholeBook,
}

/// 抗吐槽过滤模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BanterFilterMode {
    /// 默认：忽略作者附言，并将角色吐槽/比喻/假设/否定归入折叠区
    FilterBanter,
    /// 严格字面（含对话与吐槽，便于精确查找台词原句）
    IncludeAll,
}

/// 高级检索配置项。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchOptions {
    pub proximity_mode: ProximityMode,
    pub window_chars: usize,
    pub banter_mode: BanterFilterMode,
    pub max_snippets_per_book: usize,
    pub show_folded_banter: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            proximity_mode: ProximityMode::SceneWindow,
            window_chars: DEFAULT_SCENE_WINDOW_CHARS,
            banter_mode: BanterFilterMode::FilterBanter,
            max_snippets_per_book: 3,
            show_folded_banter: false,
        }
    }
}

/// 单本书的检索命中片段与所属章节信息（向后兼容旧接口）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHitSnippet {
    pub book_id: u32,
    pub relative_path: String,
    /// 自动向上回溯匹配最近的 `"第X章/节/回/卷/集"` 标题行。
    pub chapter_title: Option<String>,
    /// 命中词所在的自然段（限制最大长度 200 字）。
    pub paragraph_text: String,
    /// 用于前端高亮的 UTF-8 字节区间（相对于 `paragraph_text`）。
    pub match_byte_ranges: Vec<(usize, usize)>,
}

/// 单条带真实度评级的原文证据片段。
#[derive(Debug, Clone, PartialEq)]
pub struct SnippetEvidence {
    pub chapter_title: Option<String>,
    pub paragraph_text: String,
    pub match_byte_ranges: Vec<(usize, usize)>,
    pub reality_kind: HitRealityKind,
    pub reality_score: f32,
    pub proximity_score: f32,
}

/// 单本书聚合后的检索结果（含书级打分、真实度评级与多条不同章节证据）。
#[derive(Debug, Clone, PartialEq)]
pub struct BookSearchMatch {
    pub book_id: u32,
    pub relative_path: String,
    pub score: f64,
    pub real_hit_count: u32,
    pub mention_count: u32,
    pub best_reality: HitRealityKind,
    pub folded_banter: bool,
    pub snippets: Vec<SnippetEvidence>,
}

/// 一组同义/近义概念（主词 + 可选同义词 + 全库 IDF 稀有度权重）。
#[derive(Debug, Clone)]
pub struct ConceptGroup {
    /// 第 0 项为主词（权重 1.0），其余为同义/近义词（权重 0.82）。
    pub variants: Vec<String>,
    /// 该概念组的 IDF 稀有度权重（由全库文档频次实时计算）。
    pub idf_weight: f64,
}

/// 单本书的加权概念/同义词检索命中结果。
#[derive(Debug, Clone)]
pub struct WeightedBookMatch {
    pub book_match: BookSearchMatch,
    /// 本书实际命中的原词或同义词（用于前端精确高亮真实命中词）
    pub matched_terms: Vec<String>,
    /// 是否依赖同义/近义词命中
    pub used_synonym: bool,
}

/// 加权概念/同义词与部分命中（Quorum）分页检索结果。
#[derive(Debug, Clone)]
pub struct WeightedSearchPageResult {
    pub total_matched_books: u32,
    pub elapsed_ms: f64,
    pub hits: Vec<WeightedBookMatch>,
    pub all_matched_ids: RoaringBitmap,
}

/// 供轻量语义重排/证据定位使用的零拷贝非吐槽候选段落。
#[derive(Debug, Clone, PartialEq)]
pub struct CandidatePassage {
    pub chapter_title: Option<String>,
    pub text: String,
    pub reality_kind: HitRealityKind,
    pub reality_score: f32,
}

/// 分页检索返回结果（向后兼容旧接口）。
#[derive(Debug, Clone)]
pub struct SearchPageResult {
    /// 正文验证后的真实命中书籍数，翻页时保持一致。
    pub total_matched_books: u32,
    pub elapsed_ms: f64,
    /// 当前页（如 `offset=0, limit=20`）精扫出的真实命中段落。
    pub hits: Vec<SearchHitSnippet>,
}

/// 带精确匹配、抗吐槽与多证据聚合的分页检索返回结果。
#[derive(Debug, Clone)]
pub struct AdvancedSearchPageResult {
    /// 正式命中的书籍总数（`show_folded_banter=false` 时为真实剧情命中数，为 `true` 时为吐槽折叠数）。
    pub total_matched_books: u32,
    /// 仅在角色吐槽/比喻/假设/否定中提及而被折叠的书籍总数。
    pub folded_banter_books: u32,
    pub elapsed_ms: f64,
    pub hits: Vec<BookSearchMatch>,
}

#[derive(Debug, Clone, PartialEq)]
struct SearchCacheKey {
    query: String,
    proximity_mode: ProximityMode,
    window_chars: usize,
    banter_mode: BanterFilterMode,
    legacy_mode: bool,
    candidates: RoaringBitmap,
}

pub(crate) struct CachedSearch {
    key: SearchCacheKey,
    matched_ranked: Arc<Vec<(u32, f64)>>,
    folded_ranked: Arc<Vec<(u32, f64)>>,
}

const SEARCH_CACHE_ENTRIES: usize = 8;

/// 预编译的查询匹配器（跨 `rayon` 线程共享，避免每本书重复构建状态机）。
struct QueryMatchers<'a> {
    terms: Vec<&'a str>,
    ordered_pairs: Vec<(usize, usize)>,
    utf8_single: Option<memmem::Finder<'a>>,
    utf8_multi: Option<AhoCorasick>,
    gb_terms: Vec<Vec<u8>>,
    gb_single: Option<memmem::Finder<'static>>,
    gb_multi: Option<AhoCorasick>,
}

impl<'a> QueryMatchers<'a> {
    fn new(terms: Vec<&'a str>, ordered_pairs: Vec<(usize, usize)>) -> Result<Self> {
        let mut gb_terms = Vec::with_capacity(terms.len());
        for &term in &terms {
            let (encoded, _, _) = GB18030.encode(term);
            gb_terms.push(encoded.into_owned());
        }

        let any_ascii_alpha = terms
            .iter()
            .any(|t| t.bytes().any(|b| b.is_ascii_alphabetic()));

        let (utf8_single, utf8_multi, gb_single, gb_multi) = if terms.len() == 1 && !any_ascii_alpha
        {
            let utf8_finder = memmem::Finder::new(terms[0].as_bytes());
            let gb_finder = memmem::Finder::new(&gb_terms[0]).into_owned();
            (Some(utf8_finder), None, Some(gb_finder), None)
        } else {
            let utf8_ac = AhoCorasickBuilder::new()
                .ascii_case_insensitive(any_ascii_alpha)
                .build(&terms)
                .context("failed to build UTF-8 AhoCorasick")?;
            let gb_ac = AhoCorasickBuilder::new()
                .ascii_case_insensitive(any_ascii_alpha)
                .build(&gb_terms)
                .context("failed to build GB18030 AhoCorasick")?;
            (None, Some(utf8_ac), None, Some(gb_ac))
        };

        Ok(Self {
            terms,
            ordered_pairs,
            utf8_single,
            utf8_multi,
            gb_terms,
            gb_single,
            gb_multi,
        })
    }

    #[inline]
    fn is_single(&self) -> bool {
        self.terms.len() == 1
    }

    fn find_single_utf8(&self, haystack: &[u8]) -> Option<usize> {
        if let Some(f) = &self.utf8_single {
            f.find(haystack)
        } else {
            self.utf8_multi
                .as_ref()
                .and_then(|ac| ac.find(haystack).map(|m| m.start()))
        }
    }

    fn for_each_single_utf8(&self, haystack: &[u8], mut cb: impl FnMut(usize) -> bool) {
        if let Some(f) = &self.utf8_single {
            for pos in f.find_iter(haystack) {
                if !cb(pos) {
                    break;
                }
            }
        } else if let Some(ac) = &self.utf8_multi {
            for m in ac.find_overlapping_iter(haystack) {
                if !cb(m.start()) {
                    break;
                }
            }
        }
    }

    fn for_each_single_gb(&self, haystack: &[u8], mut cb: impl FnMut(usize) -> bool) {
        if let Some(f) = &self.gb_single {
            for pos in f.find_iter(haystack) {
                if !cb(pos) {
                    break;
                }
            }
        } else if let Some(ac) = &self.gb_multi {
            for m in ac.find_overlapping_iter(haystack) {
                if !cb(m.start()) {
                    break;
                }
            }
        }
    }
}

/// 精扫内部单书结果：区分正式命中与仅吐槽折叠命中。
struct ScannedBookOutcome {
    book_match: BookSearchMatch,
}

impl NovelSearchEngine {
    /// 毫秒级两阶段分页全文检索（保留原有行为与签名，兼容既有调用方）。
    pub fn search(
        &self,
        query: &str,
        page_offset: usize,
        page_limit: usize,
    ) -> Result<SearchPageResult> {
        self.search_filtered(query, page_offset, page_limit, None)
    }

    /// 带预过滤 `RoaringBitmap` 的两阶段分页检索（保留原有字面全书语义以兼容既有测试）。
    pub fn search_filtered(
        &self,
        query: &str,
        page_offset: usize,
        page_limit: usize,
        allowed_book_ids: Option<&RoaringBitmap>,
    ) -> Result<SearchPageResult> {
        let start = Instant::now();
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(SearchPageResult {
                total_matched_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
            });
        }

        let terms = split_query_terms(trimmed);
        let keys = extract_query_keys(trimmed);
        if terms.is_empty() || keys.is_empty() {
            return Ok(SearchPageResult {
                total_matched_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
            });
        }

        let opts = SearchOptions {
            proximity_mode: ProximityMode::WholeBook,
            window_chars: DEFAULT_SCENE_WINDOW_CHARS,
            banter_mode: BanterFilterMode::IncludeAll,
            max_snippets_per_book: 1,
            show_folded_banter: false,
        };

        let cache_key_base = |candidates: RoaringBitmap| SearchCacheKey {
            query: trimmed.to_string(),
            proximity_mode: opts.proximity_mode,
            window_chars: opts.window_chars,
            banter_mode: opts.banter_mode,
            legacy_mode: true,
            candidates,
        };

        let (candidate_ids, candidate_metas_lookup, cached_ids, generation) = self
            .collect_coarse_candidates(
                &keys,
                allowed_book_ids,
                &cache_key_base,
                page_offset,
                page_limit,
                false,
            )?;

        if candidate_ids.is_empty() {
            return Ok(SearchPageResult {
                total_matched_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
            });
        }

        let matchers = QueryMatchers::new(terms, Vec::new())?;
        if let Some((matched, _)) = cached_ids {
            let hits = candidate_metas_lookup
                .par_iter()
                .filter_map(|meta| scan_book_for_hit(&self.library_root, meta.as_ref()?, &matchers))
                .collect();
            return Ok(SearchPageResult {
                total_matched_books: matched.len() as u32,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits,
            });
        }

        let mut hits = Vec::with_capacity(page_limit.min(candidate_metas_lookup.len()));
        let mut matched_ranked = Vec::new();
        for batch in candidate_metas_lookup.chunks(128) {
            let verified: Vec<SearchHitSnippet> = batch
                .par_iter()
                .filter_map(|meta| scan_book_for_hit(&self.library_root, meta.as_ref()?, &matchers))
                .collect();
            for hit in verified {
                let rank = matched_ranked.len();
                matched_ranked.push((hit.book_id, 50.0));
                if rank >= page_offset && hits.len() < page_limit {
                    hits.push(hit);
                }
            }
        }

        let total_matched_books = matched_ranked.len() as u32;
        self.store_cache(
            generation,
            cache_key_base(candidate_ids),
            matched_ranked,
            Vec::new(),
        );

        Ok(SearchPageResult {
            total_matched_books,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            hits,
        })
    }

    /// 精确匹配 + 抗角色吐槽 + 多证据书级聚合检索。
    ///
    /// - 支持 `"精确短语"`、`A >> B` 顺序、`~N` 邻近窗口；
    /// - 默认过滤作者附言，并将全书仅在角色吐槽/比喻/假设/否定中提及的书归入 `folded_banter_books`；
    /// - 按书级得分降序排序（对数频次平滑，防止百万字长书碾压短篇），翻页直接命中缓存。
    pub fn search_advanced(
        &self,
        query: &str,
        page_offset: usize,
        page_limit: usize,
        allowed_book_ids: Option<&RoaringBitmap>,
        options: &SearchOptions,
    ) -> Result<AdvancedSearchPageResult> {
        let parsed = parse_query(query);
        self.search_parsed(&parsed, page_offset, page_limit, allowed_book_ids, options)
    }

    /// 使用已解析的 [`ParsedQuery`] 执行精确抗吐槽检索。
    pub fn search_parsed(
        &self,
        parsed: &ParsedQuery,
        page_offset: usize,
        page_limit: usize,
        allowed_book_ids: Option<&RoaringBitmap>,
        options: &SearchOptions,
    ) -> Result<AdvancedSearchPageResult> {
        let start = Instant::now();
        if !parsed.has_positive() {
            return Ok(AdvancedSearchPageResult {
                total_matched_books: 0,
                folded_banter_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
            });
        }

        let keys = parsed.coarse_keys();
        if keys.is_empty() {
            return Ok(AdvancedSearchPageResult {
                total_matched_books: 0,
                folded_banter_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
            });
        }

        let effective_window = parsed
            .custom_window_chars
            .unwrap_or(options.window_chars)
            .clamp(MIN_WINDOW_CHARS, MAX_WINDOW_CHARS);
        let effective_proximity = if parsed.custom_window_chars.is_some() {
            ProximityMode::SceneWindow
        } else {
            options.proximity_mode
        };
        let effective_opts = SearchOptions {
            proximity_mode: effective_proximity,
            window_chars: effective_window,
            banter_mode: options.banter_mode,
            max_snippets_per_book: options.max_snippets_per_book.clamp(1, 5),
            show_folded_banter: options.show_folded_banter,
        };

        let canonical_q = canonical_positive_key(parsed);
        let cache_key_base = |candidates: RoaringBitmap| SearchCacheKey {
            query: canonical_q.clone(),
            proximity_mode: effective_opts.proximity_mode,
            window_chars: effective_opts.window_chars,
            banter_mode: effective_opts.banter_mode,
            legacy_mode: false,
            candidates,
        };

        let (candidate_ids, candidate_metas_lookup, cached, generation) = self
            .collect_coarse_candidates(
                &keys,
                allowed_book_ids,
                &cache_key_base,
                page_offset,
                page_limit,
                effective_opts.show_folded_banter,
            )?;

        if candidate_ids.is_empty() {
            return Ok(AdvancedSearchPageResult {
                total_matched_books: 0,
                folded_banter_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
            });
        }

        let terms: Vec<&str> = parsed.positive_terms.iter().map(String::as_str).collect();
        let matchers = QueryMatchers::new(terms, parsed.ordered_pairs.clone())?;

        // 缓存命中：仅对当前页书籍提取片段，毫秒返回
        if let Some((matched_ranked, folded_ranked)) = cached {
            let target_list = if effective_opts.show_folded_banter {
                &folded_ranked
            } else {
                &matched_ranked
            };
            let score_map: std::collections::HashMap<u32, f64> = target_list
                .iter()
                .skip(page_offset)
                .take(page_limit)
                .copied()
                .collect();

            let hits: Vec<BookSearchMatch> = candidate_metas_lookup
                .par_iter()
                .filter_map(|meta| {
                    let m = meta.as_ref()?;
                    let mut outcome =
                        scan_book_advanced(&self.library_root, m, &matchers, &effective_opts)?;
                    if let Some(&cached_score) = score_map.get(&m.book_id) {
                        outcome.book_match.score = cached_score;
                    }
                    if outcome.book_match.folded_banter == effective_opts.show_folded_banter {
                        Some(outcome.book_match)
                    } else {
                        None
                    }
                })
                .collect();

            return Ok(AdvancedSearchPageResult {
                total_matched_books: target_list.len() as u32,
                folded_banter_books: folded_ranked.len() as u32,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits,
            });
        }

        // 未命中缓存：分批并发精扫并按书级得分排序，仅保留当前页完整片段
        let mut matched_all: Vec<BookSearchMatch> = Vec::new();
        let mut folded_all: Vec<BookSearchMatch> = Vec::new();

        for batch in candidate_metas_lookup.chunks(128) {
            let batch_outcomes: Vec<ScannedBookOutcome> = batch
                .par_iter()
                .filter_map(|meta| {
                    scan_book_advanced(
                        &self.library_root,
                        meta.as_ref()?,
                        &matchers,
                        &effective_opts,
                    )
                })
                .collect();

            for outcome in batch_outcomes {
                if outcome.book_match.folded_banter {
                    folded_all.push(outcome.book_match);
                } else {
                    matched_all.push(outcome.book_match);
                }
            }
        }

        matched_all.sort_unstable_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.book_id.cmp(&b.book_id))
        });
        folded_all.sort_unstable_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.book_id.cmp(&b.book_id))
        });

        let matched_ranked: Vec<(u32, f64)> =
            matched_all.iter().map(|m| (m.book_id, m.score)).collect();
        let folded_ranked: Vec<(u32, f64)> =
            folded_all.iter().map(|m| (m.book_id, m.score)).collect();

        let folded_count = folded_ranked.len() as u32;
        let (total_matched_books, hits) = if effective_opts.show_folded_banter {
            let total = folded_all.len() as u32;
            let page_hits = folded_all
                .into_iter()
                .skip(page_offset)
                .take(page_limit)
                .collect();
            (total, page_hits)
        } else {
            let total = matched_all.len() as u32;
            let page_hits = matched_all
                .into_iter()
                .skip(page_offset)
                .take(page_limit)
                .collect();
            (total, page_hits)
        };

        self.store_cache(
            generation,
            cache_key_base(candidate_ids),
            matched_ranked,
            folded_ranked,
        );

        Ok(AdvancedSearchPageResult {
            total_matched_books,
            folded_banter_books: folded_count,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            hits,
        })
    }

    /// 快速查找正文中命中指定排除词的 `BookID` 集合。
    ///
    /// - `ExclusionStrictness::PlotOnly`（默认 `-词`）：跳过作者附言与角色吐槽/比喻/假设/否定，
    ///   仅当书内出现至少 1 处真实内容命中（`reality_score >= 0.6`）时才纳入排除集合；
    /// - `ExclusionStrictness::Literal`（`--词`）：全书任意位置出现字面命中即立刻早停纳入排除集合。
    pub fn find_exclusion_matches(
        &self,
        term: &str,
        strictness: ExclusionStrictness,
        allowed_book_ids: &RoaringBitmap,
    ) -> Result<RoaringBitmap> {
        let trimmed = term.trim();
        if trimmed.is_empty() || allowed_book_ids.is_empty() {
            return Ok(RoaringBitmap::new());
        }
        let keys = extract_query_keys(trimmed);
        if keys.is_empty() {
            return Ok(RoaringBitmap::new());
        }

        let (candidate, metas) = {
            let state = self.state.read();
            let candidate = intersect_keys_locked(&state, &keys, Some(allowed_book_ids))?;
            if candidate.is_empty() {
                return Ok(RoaringBitmap::new());
            }
            let metas: Vec<Option<BookMeta>> = candidate
                .iter()
                .map(|id| state.books_by_id.get(&id).cloned())
                .collect();
            (candidate, metas)
        };
        if candidate.is_empty() {
            return Ok(RoaringBitmap::new());
        }

        let matchers = QueryMatchers::new(vec![trimmed], Vec::new())?;
        let mut excluded = RoaringBitmap::new();
        for batch in metas.chunks(128) {
            let hit_ids: Vec<u32> = batch
                .par_iter()
                .filter_map(|meta| {
                    let m = meta.as_ref()?;
                    if book_matches_exclusion(&self.library_root, m, &matchers, strictness) {
                        Some(m.book_id)
                    } else {
                        None
                    }
                })
                .collect();
            for id in hit_ids {
                excluded.insert(id);
            }
        }
        Ok(excluded)
    }

    /// 返回当前索引中有效（未删除）书籍总数，供实时 IDF / PMI 计算使用。
    pub fn total_active_books(&self) -> u64 {
        let state = self.state.read();
        state
            .books_by_id
            .len()
            .saturating_sub(state.deleted.len() as usize) as u64
    }

    /// 微秒级查询任意词项在全库中的文档频次（DF：含该词特征键的书籍数，支持 ASCII 大小写变体合并）。
    pub fn term_doc_freq(&self, term: &str) -> u64 {
        let keys = extract_query_keys(term);
        if keys.is_empty() {
            return 0;
        }
        let state = self.state.read();
        intersect_keys_locked(&state, &keys, None)
            .map(|bm| bm.len())
            .unwrap_or(0)
    }

    /// 基于全库 `dict.fst` 单字与双字文档频次计算双字结合紧密度（Simpson 重叠度 + 平滑 PMI），
    /// 用于无标点长句真分词，零外部词典、零额外磁盘占用。
    pub fn bigram_cohesion(&self, c1: char, c2: char) -> f64 {
        let state = self.state.read();
        let n = state
            .books_by_id
            .len()
            .saturating_sub(state.deleted.len() as usize) as f64;
        if n < 1.0 {
            return 0.0;
        }
        let df12 = key_doc_freq_locked(&state, pack_bigram_key(c1, c2)) as f64;
        if df12 < 1.0 {
            return -2.0;
        }
        let df1 = key_doc_freq_locked(&state, pack_unigram_key(c1)) as f64;
        let df2 = key_doc_freq_locked(&state, pack_unigram_key(c2)) as f64;
        let min_df = df1.min(df2).max(1.0);
        let overlap = (df12 / min_df).clamp(0.0, 1.0);
        let pmi = ((n * df12) / (df1.max(1.0) * df2.max(1.0))).ln();
        overlap * 4.0 + (pmi.clamp(-4.0, 4.0) + 4.0) * 0.25
    }

    /// IDF 加权概念组 / 同义词 / 部分命中（Minimum-Should-Match）抗吐槽检索。
    ///
    /// - 每个 [`ConceptGroup`] 组内同义词取并集（OR），不同概念组按 IDF 权重累积打分；
    /// - 仅保留真实非吐槽正文命中满足 `min_matched_groups` 且命中 IDF 占比 `>= min_idf_ratio` 的书籍；
    /// - 候选精扫受 Top-320 上限保护，3.2 万书库下保持毫秒至数十毫秒级响应。
    #[allow(clippy::too_many_arguments)]
    pub fn search_weighted_concepts(
        &self,
        groups: &[ConceptGroup],
        min_matched_groups: usize,
        min_idf_ratio: f64,
        page_offset: usize,
        page_limit: usize,
        allowed_book_ids: Option<&RoaringBitmap>,
        options: &SearchOptions,
    ) -> Result<WeightedSearchPageResult> {
        let start = Instant::now();
        let active_groups: Vec<&ConceptGroup> = groups
            .iter()
            .filter(|g| !g.variants.is_empty() && g.idf_weight > 0.0)
            .collect();
        if active_groups.is_empty() {
            return Ok(WeightedSearchPageResult {
                total_matched_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
                all_matched_ids: RoaringBitmap::new(),
            });
        }

        let total_idf: f64 = active_groups.iter().map(|g| g.idf_weight).sum();
        let min_groups = min_matched_groups.clamp(1, active_groups.len());
        let min_idf = total_idf * min_idf_ratio.clamp(0.0, 1.0);

        // 1. 粗排：逐概念组取同义词并集，累加每本书的命中组数与 IDF 权重
        let mut book_scores: std::collections::HashMap<u32, (usize, f64)> =
            std::collections::HashMap::new();
        {
            let state = self.state.read();
            for group in &active_groups {
                let mut group_bm = RoaringBitmap::new();
                for variant in &group.variants {
                    let keys = extract_query_keys(variant);
                    if keys.is_empty() {
                        continue;
                    }
                    if let Ok(bm) = intersect_keys_locked(&state, &keys, allowed_book_ids) {
                        group_bm |= bm;
                    }
                }
                for book_id in group_bm.iter() {
                    book_scores
                        .entry(book_id)
                        .and_modify(|e| {
                            e.0 += 1;
                            e.1 += group.idf_weight;
                        })
                        .or_insert((1, group.idf_weight));
                }
            }
        }

        let mut coarse: Vec<(u32, usize, f64)> = book_scores
            .into_iter()
            .filter(|&(_, (cnt, idf))| cnt >= min_groups && idf + 1e-9 >= min_idf)
            .map(|(id, (cnt, idf))| (id, cnt, idf))
            .collect();

        if coarse.is_empty() {
            return Ok(WeightedSearchPageResult {
                total_matched_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
                all_matched_ids: RoaringBitmap::new(),
            });
        }

        coarse.sort_unstable_by(|a, b| {
            b.2.total_cmp(&a.2)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        coarse.truncate(320);

        let metas: Vec<Option<BookMeta>> = {
            let state = self.state.read();
            coarse
                .iter()
                .map(|&(id, _, _)| state.books_by_id.get(&id).cloned())
                .collect()
        };

        // 2. 预编译全组多变体 Aho-Corasick（一次遍历同时匹配全部主词与同义词）
        let mut flat_terms: Vec<&str> = Vec::new();
        let mut flat_gb: Vec<Vec<u8>> = Vec::new();
        let mut pat_meta: Vec<(usize, bool)> = Vec::new();
        for (g_idx, group) in active_groups.iter().enumerate() {
            for (v_idx, variant) in group.variants.iter().enumerate() {
                if variant.is_empty() {
                    continue;
                }
                if flat_terms.contains(&variant.as_str()) {
                    continue;
                }
                flat_terms.push(variant.as_str());
                let (enc, _, _) = GB18030.encode(variant);
                flat_gb.push(enc.into_owned());
                pat_meta.push((g_idx, v_idx == 0));
            }
        }
        if flat_terms.is_empty() {
            return Ok(WeightedSearchPageResult {
                total_matched_books: 0,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                hits: Vec::new(),
                all_matched_ids: RoaringBitmap::new(),
            });
        }

        let any_ascii = flat_terms
            .iter()
            .any(|t| t.bytes().any(|b| b.is_ascii_alphabetic()));
        let utf8_ac = AhoCorasickBuilder::new()
            .ascii_case_insensitive(any_ascii)
            .build(&flat_terms)
            .context("failed to build weighted UTF-8 AhoCorasick")?;
        let gb_ac = AhoCorasickBuilder::new()
            .ascii_case_insensitive(any_ascii)
            .build(&flat_gb)
            .context("failed to build weighted GB18030 AhoCorasick")?;

        let ctx = WeightedScanCtx {
            groups: &active_groups,
            flat_terms: &flat_terms,
            pat_meta: &pat_meta,
            utf8_ac: &utf8_ac,
            gb_ac: &gb_ac,
            min_groups,
            min_idf,
            total_idf,
            options,
        };

        // 3. 并行精扫 + 抗吐槽核验 + 真实命中词/片段抽取
        let mut verified: Vec<WeightedBookMatch> = metas
            .par_iter()
            .filter_map(|meta| scan_book_weighted(&self.library_root, meta.as_ref()?, &ctx))
            .collect();

        verified.sort_unstable_by(|a, b| {
            b.book_match
                .score
                .total_cmp(&a.book_match.score)
                .then_with(|| a.book_match.book_id.cmp(&b.book_match.book_id))
        });

        let mut all_matched_ids = RoaringBitmap::new();
        for item in &verified {
            all_matched_ids.insert(item.book_match.book_id);
        }
        let total_matched_books = verified.len() as u32;
        let hits = verified
            .into_iter()
            .skip(page_offset)
            .take(page_limit)
            .collect();

        Ok(WeightedSearchPageResult {
            total_matched_books,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            hits,
            all_matched_ids,
        })
    }

    /// 从最近一次检索缓存中读取某次 `search_parsed` 命中的全部书目 ID（用于多层回退时精确去重且保持翻页确定性）。
    pub fn search_cached_matched_bitmap(
        &self,
        parsed: &ParsedQuery,
        allowed_book_ids: Option<&RoaringBitmap>,
        options: &SearchOptions,
    ) -> Option<RoaringBitmap> {
        if !parsed.has_positive() {
            return None;
        }
        let keys = parsed.coarse_keys();
        if keys.is_empty() {
            return None;
        }
        let effective_window = parsed
            .custom_window_chars
            .unwrap_or(options.window_chars)
            .clamp(MIN_WINDOW_CHARS, MAX_WINDOW_CHARS);
        let effective_proximity = if parsed.custom_window_chars.is_some() {
            ProximityMode::SceneWindow
        } else {
            options.proximity_mode
        };
        let state = self.state.read();
        let candidate = intersect_keys_locked(&state, &keys, allowed_book_ids).ok()?;
        let lookup_key = SearchCacheKey {
            query: canonical_positive_key(parsed),
            proximity_mode: effective_proximity,
            window_chars: effective_window,
            banter_mode: options.banter_mode,
            legacy_mode: false,
            candidates: candidate,
        };
        let entry = state.search_cache.iter().find(|e| e.key == lookup_key)?;
        let mut bm = RoaringBitmap::new();
        for &(id, _) in entry.matched_ranked.iter() {
            bm.insert(id);
        }
        Some(bm)
    }

    /// 针对已知命中的单本书快速抽取正文匹配片段（用于为书名/简介命中补充真实正文证据）。
    pub fn extract_matching_snippets(
        &self,
        book_id: u32,
        parsed: &ParsedQuery,
        options: &SearchOptions,
    ) -> Option<BookSearchMatch> {
        if !parsed.has_positive() {
            return None;
        }
        let meta = self.get_book(book_id)?;
        let terms: Vec<&str> = parsed.positive_terms.iter().map(String::as_str).collect();
        let matchers = QueryMatchers::new(terms, parsed.ordered_pairs.clone()).ok()?;
        let effective_window = parsed
            .custom_window_chars
            .unwrap_or(options.window_chars)
            .clamp(MIN_WINDOW_CHARS, MAX_WINDOW_CHARS);
        let effective_proximity = if parsed.custom_window_chars.is_some() {
            ProximityMode::SceneWindow
        } else {
            options.proximity_mode
        };
        let effective_opts = SearchOptions {
            proximity_mode: effective_proximity,
            window_chars: effective_window,
            banter_mode: options.banter_mode,
            max_snippets_per_book: options.max_snippets_per_book.clamp(1, 5),
            show_folded_banter: options.show_folded_banter,
        };
        let outcome = scan_book_advanced(&self.library_root, &meta, &matchers, &effective_opts)?;
        if outcome.book_match.folded_banter && !effective_opts.show_folded_banter {
            return None;
        }
        Some(outcome.book_match)
    }

    /// 供语义精排使用：优先从书中抽取含任意查询概念词的非吐槽正文段，不足时用均匀采样段补齐。
    pub fn extract_book_keyword_passages(
        &self,
        book_id: u32,
        keywords: &[String],
        max_passages: usize,
        filter_banter: bool,
    ) -> Vec<CandidatePassage> {
        let cap = max_passages.clamp(1, 32);
        let mut out: Vec<CandidatePassage> = Vec::with_capacity(cap);
        if !keywords.is_empty() {
            if let Some(meta) = self.get_book(book_id) {
                let terms: Vec<&str> = keywords
                    .iter()
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
                    .take(8)
                    .collect();
                if !terms.is_empty() {
                    for &kw in &terms {
                        if out.len() >= cap.min(4) {
                            break;
                        }
                        if let Ok(matchers) = QueryMatchers::new(vec![kw], Vec::new()) {
                            let opts = SearchOptions {
                                proximity_mode: ProximityMode::SceneWindow,
                                window_chars: DEFAULT_SCENE_WINDOW_CHARS,
                                banter_mode: if filter_banter {
                                    BanterFilterMode::FilterBanter
                                } else {
                                    BanterFilterMode::IncludeAll
                                },
                                max_snippets_per_book: 2,
                                show_folded_banter: false,
                            };
                            if let Some(outcome) =
                                scan_book_advanced(&self.library_root, &meta, &matchers, &opts)
                            {
                                if !outcome.book_match.folded_banter {
                                    for ev in outcome.book_match.snippets {
                                        if out.len() >= cap {
                                            break;
                                        }
                                        if !out.iter().any(|p| p.text == ev.paragraph_text) {
                                            out.push(CandidatePassage {
                                                chapter_title: ev.chapter_title,
                                                text: ev.paragraph_text,
                                                reality_kind: ev.reality_kind,
                                                reality_score: ev.reality_score,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if out.len() < cap {
            let uniform = self.extract_book_candidate_passages(book_id, cap, filter_banter);
            for p in uniform {
                if out.len() >= cap {
                    break;
                }
                if !out.iter().any(|existing| existing.text == p.text) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// 零拷贝按均匀锚点从单本书中抽取最多 `max_passages` 段高质量原文（自动跳过作者附言，
    /// 开启 `filter_banter` 时过滤角色吐槽/比喻/假设段），供阶段三轻量语义精排定位原文证据，
    /// 无需维护 7GB 级全文副本数据库。
    pub fn extract_book_candidate_passages(
        &self,
        book_id: u32,
        max_passages: usize,
        filter_banter: bool,
    ) -> Vec<CandidatePassage> {
        let cap = max_passages.clamp(1, 32);
        let Some(meta) = self.get_book(book_id) else {
            return Vec::new();
        };
        let full_path = crate::manifest::to_long_path(&self.library_root.join(&meta.relative_path));

        if meta.format == "txt" && (meta.is_utf8 || meta.is_gb18030) {
            let Ok(file) = File::open(&full_path) else {
                return Vec::new();
            };
            let Ok(file_meta) = file.metadata() else {
                return Vec::new();
            };
            if file_meta.len() == 0 {
                return Vec::new();
            }
            let Ok(mmap) = (unsafe { Mmap::map(&file) }) else {
                return Vec::new();
            };
            let raw_all: &[u8] = mmap.as_ref();
            if meta.is_utf8 {
                let raw = raw_all.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw_all);
                return sample_utf8_passages(raw, cap, filter_banter);
            }
            return sample_gb18030_passages(raw_all, cap, filter_banter);
        }

        let Ok(extracted) = crate::format::extract_index_text(&full_path) else {
            return Vec::new();
        };
        if extracted.text.is_empty() {
            return Vec::new();
        }
        sample_utf8_passages(extracted.text.as_bytes(), cap, filter_banter)
    }

    #[allow(clippy::type_complexity)]
    fn collect_coarse_candidates<F>(
        &self,
        keys: &[u64],
        allowed_book_ids: Option<&RoaringBitmap>,
        build_key: &F,
        page_offset: usize,
        page_limit: usize,
        use_folded_list: bool,
    ) -> Result<(
        RoaringBitmap,
        Vec<Option<BookMeta>>,
        Option<(Arc<Vec<(u32, f64)>>, Arc<Vec<(u32, f64)>>)>,
        u64,
    )>
    where
        F: Fn(RoaringBitmap) -> SearchCacheKey,
    {
        let state = self.state.read();
        let candidate = intersect_keys_locked(&state, keys, allowed_book_ids)?;
        if candidate.is_empty() {
            return Ok((candidate, Vec::new(), None, state.generation));
        }

        let lookup_key = build_key(candidate.clone());
        let cached = state
            .search_cache
            .iter()
            .find(|entry| entry.key == lookup_key)
            .map(|entry| {
                (
                    Arc::clone(&entry.matched_ranked),
                    Arc::clone(&entry.folded_ranked),
                )
            });

        let ids: Vec<u32> = match &cached {
            Some((matched, folded)) => {
                let list = if use_folded_list { folded } else { matched };
                list.iter()
                    .skip(page_offset)
                    .take(page_limit)
                    .map(|&(id, _)| id)
                    .collect()
            }
            None => candidate.iter().collect(),
        };

        let metas: Vec<Option<BookMeta>> = ids
            .iter()
            .map(|id| state.books_by_id.get(id).cloned())
            .collect();

        Ok((candidate, metas, cached, state.generation))
    }

    fn store_cache(
        &self,
        generation: u64,
        key: SearchCacheKey,
        matched_ranked: Vec<(u32, f64)>,
        folded_ranked: Vec<(u32, f64)>,
    ) {
        let mut state = self.state.write();
        if state.generation == generation {
            if state.search_cache.len() >= SEARCH_CACHE_ENTRIES {
                state.search_cache.pop_front();
            }
            state.search_cache.push_back(CachedSearch {
                key,
                matched_ranked: Arc::new(matched_ranked),
                folded_ranked: Arc::new(folded_ranked),
            });
        }
    }
}

fn key_case_variants(key: u64) -> Vec<u64> {
    let tag = key >> 56;
    match tag {
        0x01 => {
            let cp = (key & 0x001F_FFFF) as u32;
            if let Some(c) = char::from_u32(cp) {
                if c.is_ascii_alphabetic() {
                    let lo = c.to_ascii_lowercase() as u64;
                    let hi = c.to_ascii_uppercase() as u64;
                    return vec![0x0100_0000_0000_0000 | lo, 0x0100_0000_0000_0000 | hi];
                }
            }
            vec![key]
        }
        0x02 => {
            let cp1 = ((key >> 21) & 0x001F_FFFF) as u32;
            let cp2 = (key & 0x001F_FFFF) as u32;
            let c1 = char::from_u32(cp1);
            let c2 = char::from_u32(cp2);
            let v1: [u64; 2] = match c1 {
                Some(c) if c.is_ascii_alphabetic() => {
                    [c.to_ascii_lowercase() as u64, c.to_ascii_uppercase() as u64]
                }
                _ => [cp1 as u64, cp1 as u64],
            };
            let v2: [u64; 2] = match c2 {
                Some(c) if c.is_ascii_alphabetic() => {
                    [c.to_ascii_lowercase() as u64, c.to_ascii_uppercase() as u64]
                }
                _ => [cp2 as u64, cp2 as u64],
            };
            if v1[0] == v1[1] && v2[0] == v2[1] {
                return vec![key];
            }
            let mut variants = Vec::with_capacity(4);
            for a in v1 {
                for b in v2 {
                    let k = 0x0200_0000_0000_0000 | (a << 21) | b;
                    if !variants.contains(&k) {
                        variants.push(k);
                    }
                }
            }
            variants
        }
        _ => vec![key],
    }
}

fn key_doc_freq_locked(state: &crate::indexer::IndexState, key: u64) -> u64 {
    let mut combined = RoaringBitmap::new();
    for variant in key_case_variants(key) {
        if let (Some(dict), Some(postings_mmap)) = (&state.dict, &state.postings_mmap) {
            if let Some(val) = dict.get(variant.to_be_bytes()) {
                let (offset, len) = unpack_posting_ref(val);
                let postings_bytes: &[u8] = postings_mmap.as_ref();
                if let Some(end) = offset.checked_add(len) {
                    if end <= postings_bytes.len() {
                        if let Ok(bm) =
                            RoaringBitmap::deserialize_from(&postings_bytes[offset..end])
                        {
                            if combined.is_empty() {
                                combined = bm;
                            } else {
                                combined |= bm;
                            }
                        }
                    }
                }
            }
        }
        if let Some(delta_bm) = state.delta.get(&variant) {
            combined |= delta_bm;
        }
    }
    if combined.is_empty() {
        return 0;
    }
    combined -= &state.deleted;
    combined.len()
}

struct WeightedScanCtx<'a> {
    groups: &'a [&'a ConceptGroup],
    flat_terms: &'a [&'a str],
    pat_meta: &'a [(usize, bool)],
    utf8_ac: &'a AhoCorasick,
    gb_ac: &'a AhoCorasick,
    min_groups: usize,
    min_idf: f64,
    total_idf: f64,
    options: &'a SearchOptions,
}

fn scan_book_weighted(
    library_root: &Path,
    meta: &BookMeta,
    ctx: &WeightedScanCtx<'_>,
) -> Option<WeightedBookMatch> {
    let full_path = crate::manifest::to_long_path(&library_root.join(&meta.relative_path));
    if meta.format == "txt" && (meta.is_utf8 || meta.is_gb18030) {
        let file = File::open(&full_path).ok()?;
        if file.metadata().ok()?.len() == 0 {
            return None;
        }
        let mmap = unsafe { Mmap::map(&file).ok()? };
        let raw_all: &[u8] = mmap.as_ref();
        if meta.is_utf8 {
            let raw = raw_all.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw_all);
            return scan_utf8_weighted(raw, meta, ctx);
        }
        return scan_gb18030_weighted(raw_all, meta, ctx);
    }
    let extracted = crate::format::extract_index_text(&full_path).ok()?;
    if extracted.text.is_empty() {
        return None;
    }
    scan_utf8_weighted(extracted.text.as_bytes(), meta, ctx)
}

fn build_weighted_snippet(
    paragraph: &str,
    focus_byte_offset: usize,
    ac: &AhoCorasick,
    max_chars: usize,
) -> (String, Vec<(usize, usize)>) {
    let trimmed_start = paragraph.trim_start();
    let leading_trimmed = paragraph.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end();
    let adjusted_focus = focus_byte_offset
        .saturating_sub(leading_trimmed)
        .min(trimmed.len());

    let char_indices: Vec<(usize, char)> = trimmed.char_indices().collect();
    let total_chars = char_indices.len();
    let snippet: Cow<'_, str> = if total_chars <= max_chars {
        Cow::Borrowed(trimmed)
    } else {
        let focus_char_idx = char_indices
            .partition_point(|&(byte_idx, _)| byte_idx < adjusted_focus)
            .min(total_chars.saturating_sub(1));
        let mut start_char = focus_char_idx.saturating_sub(60);
        let end_char = (start_char + max_chars).min(total_chars);
        if end_char - start_char < max_chars {
            start_char = end_char.saturating_sub(max_chars);
        }
        let start_byte = char_indices[start_char].0;
        let end_byte = if end_char < total_chars {
            char_indices[end_char].0
        } else {
            trimmed.len()
        };
        Cow::Borrowed(&trimmed[start_byte..end_byte])
    };
    let paragraph_text = snippet.into_owned();
    let ranges: Vec<(usize, usize)> = ac
        .find_overlapping_iter(paragraph_text.as_bytes())
        .map(|m| (m.start(), m.end()))
        .collect();
    (paragraph_text, ranges)
}

struct WeightedParaAcc {
    group_real: Vec<bool>,
    group_primary: Vec<bool>,
    group_term: Vec<Option<String>>,
    best_snippets: Vec<(f64, usize, SnippetEvidence)>,
    real_hit_count: u32,
}

impl WeightedParaAcc {
    fn new(n_groups: usize) -> Self {
        Self {
            group_real: vec![false; n_groups],
            group_primary: vec![false; n_groups],
            group_term: vec![None; n_groups],
            best_snippets: Vec::new(),
            real_hit_count: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_para(
        &mut self,
        ctx: &WeightedScanCtx<'_>,
        byte_anchor: usize,
        prev_para: &str,
        para_str: &str,
        next_para: &str,
        near_edge: bool,
        chapter_title: Option<String>,
        hits_in_para: &[(usize, usize, usize)],
    ) {
        if hits_in_para.is_empty() {
            return;
        }
        let n_groups = ctx.groups.len();
        let mut para_groups = vec![false; n_groups];
        let mut para_idf = 0.0f64;
        let mut best_reality = RealityAssessment::from_kind(HitRealityKind::AuthorNote);
        let mut focus_rel = hits_in_para[0].1;

        for &(pid, rs, re) in hits_in_para {
            if re > para_str.len()
                || !para_str.is_char_boundary(rs)
                || !para_str.is_char_boundary(re)
            {
                continue;
            }
            let a = assess_hit_reality(prev_para, para_str, next_para, &[(rs, re)], near_edge);
            if ctx.options.banter_mode == BanterFilterMode::FilterBanter && a.kind.is_author_note()
            {
                continue;
            }
            let is_real =
                ctx.options.banter_mode == BanterFilterMode::IncludeAll || a.kind.is_real_content();
            if !is_real {
                continue;
            }
            let (g_idx, is_primary) = ctx.pat_meta[pid];
            self.group_real[g_idx] = true;
            if is_primary {
                self.group_primary[g_idx] = true;
                self.group_term[g_idx] = Some(ctx.flat_terms[pid].to_string());
            } else if self.group_term[g_idx].is_none() {
                self.group_term[g_idx] = Some(ctx.flat_terms[pid].to_string());
            }

            if !para_groups[g_idx] {
                para_groups[g_idx] = true;
                para_idf += ctx.groups[g_idx].idf_weight * if is_primary { 1.0 } else { 0.82 };
            }
            if a.score > best_reality.score {
                best_reality = a;
                focus_rel = rs;
            }
        }

        let distinct_in_para = para_groups.iter().filter(|&&b| b).count();
        if distinct_in_para == 0 {
            return;
        }
        self.real_hit_count += 1;

        let (paragraph_text, match_byte_ranges) =
            build_weighted_snippet(para_str, focus_rel, ctx.utf8_ac, MAX_MULTI_SNIPPET_CHARS);
        if match_byte_ranges.is_empty() {
            return;
        }
        let quality =
            (distinct_in_para as f64 * 10.0 + para_idf) * (best_reality.score as f64).max(0.25);
        let prox = if distinct_in_para >= 2 { 0.95 } else { 0.72 };
        insert_top_snippet(
            &mut self.best_snippets,
            quality,
            byte_anchor,
            SnippetEvidence {
                chapter_title,
                paragraph_text,
                match_byte_ranges,
                reality_kind: best_reality.kind,
                reality_score: best_reality.score,
                proximity_score: prox,
            },
            ctx.options.max_snippets_per_book.clamp(1, 3),
        );
    }

    fn all_primary_done(&self) -> bool {
        self.group_primary.iter().all(|&b| b) && self.best_snippets.len() >= 2
    }

    fn finalize(mut self, meta: &BookMeta, ctx: &WeightedScanCtx<'_>) -> Option<WeightedBookMatch> {
        let mut matched_groups = 0usize;
        let mut matched_idf_raw = 0.0f64;
        let mut matched_idf_eff = 0.0f64;
        let mut used_synonym = false;
        let mut matched_terms = Vec::new();

        for (g_idx, group) in ctx.groups.iter().enumerate() {
            if !self.group_real[g_idx] {
                continue;
            }
            matched_groups += 1;
            matched_idf_raw += group.idf_weight;
            if self.group_primary[g_idx] {
                matched_idf_eff += group.idf_weight;
            } else {
                matched_idf_eff += group.idf_weight * 0.82;
                used_synonym = true;
            }
            if let Some(ref t) = self.group_term[g_idx] {
                if !matched_terms.contains(t) {
                    matched_terms.push(t.clone());
                }
            }
        }

        if matched_groups < ctx.min_groups
            || matched_idf_raw + 1e-9 < ctx.min_idf
            || self.best_snippets.is_empty()
        {
            return None;
        }

        self.best_snippets
            .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let best_reality = self.best_snippets[0].2.reality_kind;
        let best_r_score = self.best_snippets[0].2.reality_score as f64;
        let best_prox = self.best_snippets[0].2.proximity_score as f64;
        let idf_ratio = matched_idf_eff / ctx.total_idf.max(0.01);
        let freq_bonus = 1.0 + 0.15 * (1.0 + self.real_hit_count as f64).ln();
        let score = 46.0 * idf_ratio * best_r_score.max(0.5) * best_prox * freq_bonus;
        let snippets = self.best_snippets.into_iter().map(|(_, _, s)| s).collect();

        Some(WeightedBookMatch {
            book_match: BookSearchMatch {
                book_id: meta.book_id,
                relative_path: meta.relative_path.clone(),
                score,
                real_hit_count: self.real_hit_count,
                mention_count: self.real_hit_count,
                best_reality,
                folded_banter: false,
                snippets,
            },
            matched_terms,
            used_synonym,
        })
    }
}

fn scan_utf8_weighted(
    raw: &[u8],
    meta: &BookMeta,
    ctx: &WeightedScanCtx<'_>,
) -> Option<WeightedBookMatch> {
    let mut acc = WeightedParaAcc::new(ctx.groups.len());
    let mut cur_para: Option<(usize, usize)> = None;
    let mut cur_hits: Vec<(usize, usize, usize)> = Vec::new();
    let mut sampled_paras = 0usize;
    let max_paras = MAX_SAMPLED_WINDOWS_PER_BOOK * 3;

    let flush =
        |acc: &mut WeightedParaAcc, ps: usize, pe: usize, hits: &[(usize, usize, usize)]| {
            let para_slice = trim_ascii_cr(&raw[ps..pe]);
            let para_str = String::from_utf8_lossy(para_slice);
            let (prev_para, next_para, near_edge) = extract_utf8_neighbor_paragraphs(raw, ps, pe);
            let chapter = find_chapter_title_utf8(raw, ps);
            acc.evaluate_para(
                ctx, ps, &prev_para, &para_str, &next_para, near_edge, chapter, hits,
            );
        };

    for m in ctx.utf8_ac.find_overlapping_iter(raw) {
        let in_same = cur_para.is_some_and(|(ps, pe)| m.start() >= ps && m.end() <= pe);
        if !in_same {
            if let Some((ps, pe)) = cur_para {
                flush(&mut acc, ps, pe, &cur_hits);
                sampled_paras += 1;
                if acc.all_primary_done() || sampled_paras >= max_paras {
                    cur_para = None;
                    break;
                }
            }
            let (ps, pe) = find_paragraph_bounds(raw, m.start(), m.end());
            cur_para = Some((ps, pe));
            cur_hits.clear();
        }
        if let Some((ps, _)) = cur_para {
            if cur_hits.len() < 16 {
                cur_hits.push((
                    m.pattern().as_usize(),
                    m.start().saturating_sub(ps),
                    m.end().saturating_sub(ps),
                ));
            }
        }
    }

    if let Some((ps, pe)) = cur_para {
        flush(&mut acc, ps, pe, &cur_hits);
    }

    acc.finalize(meta, ctx)
}

fn scan_gb18030_weighted(
    raw: &[u8],
    meta: &BookMeta,
    ctx: &WeightedScanCtx<'_>,
) -> Option<WeightedBookMatch> {
    let mut acc = WeightedParaAcc::new(ctx.groups.len());
    let mut last_win_end = 0usize;
    let mut sampled_wins = 0usize;
    let max_wins = MAX_SAMPLED_WINDOWS_PER_BOOK * 3;

    for m in ctx.gb_ac.find_overlapping_iter(raw) {
        if m.start() < last_win_end {
            continue;
        }
        let (win_start, win_end) = find_gb18030_safe_window(raw, m.start(), m.end());
        last_win_end = win_end;
        sampled_wins += 1;

        let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);
        let Some(first_u) = ctx.utf8_ac.find(decoded.as_bytes()) else {
            continue;
        };
        let (prev_line, para_line, next_line, _) =
            extract_utf8_line_with_neighbors(&decoded, first_u.start());
        let hits: Vec<(usize, usize, usize)> = ctx
            .utf8_ac
            .find_overlapping_iter(para_line.as_bytes())
            .take(16)
            .map(|um| (um.pattern().as_usize(), um.start(), um.end()))
            .collect();
        if hits.is_empty() {
            continue;
        }
        let near_edge = prev_line.is_empty()
            || next_line.is_empty()
            || is_chapter_title_line(prev_line)
            || is_chapter_title_line(next_line);
        let chapter = find_chapter_title_gb18030(raw, win_start);
        acc.evaluate_para(
            ctx, win_start, prev_line, para_line, next_line, near_edge, chapter, &hits,
        );
        if acc.all_primary_done() || sampled_wins >= max_wins {
            break;
        }
    }

    acc.finalize(meta, ctx)
}

fn intersect_keys_locked(
    state: &crate::indexer::IndexState,
    keys: &[u64],
    allowed_book_ids: Option<&RoaringBitmap>,
) -> Result<RoaringBitmap> {
    let mut bitmaps: Vec<RoaringBitmap> = Vec::with_capacity(keys.len());

    for &key in keys {
        let mut combined = RoaringBitmap::new();
        for variant in key_case_variants(key) {
            if let (Some(dict), Some(postings_mmap)) = (&state.dict, &state.postings_mmap) {
                if let Some(val) = dict.get(variant.to_be_bytes()) {
                    let (offset, len) = unpack_posting_ref(val);
                    let postings_bytes: &[u8] = postings_mmap.as_ref();
                    let end = offset
                        .checked_add(len)
                        .context("corrupted posting ref in dict.fst")?;
                    anyhow::ensure!(
                        end <= postings_bytes.len(),
                        "posting slice out of bounds in postings.bin"
                    );
                    let bm = RoaringBitmap::deserialize_from(&postings_bytes[offset..end])?;
                    if combined.is_empty() {
                        combined = bm;
                    } else {
                        combined |= bm;
                    }
                }
            }

            if let Some(delta_bm) = state.delta.get(&variant) {
                combined |= delta_bm;
            }
        }

        if combined.is_empty() {
            return Ok(RoaringBitmap::new());
        }

        bitmaps.push(combined);
    }

    bitmaps.sort_unstable_by_key(|bm| bm.len());
    let mut iter = bitmaps.into_iter();
    let mut candidate = iter.next().unwrap_or_default();
    for bm in iter {
        candidate &= bm;
        if candidate.is_empty() {
            return Ok(candidate);
        }
    }

    candidate -= &state.deleted;
    if let Some(allowed) = allowed_book_ids {
        candidate &= allowed;
    }

    Ok(candidate)
}

fn canonical_positive_key(parsed: &ParsedQuery) -> String {
    let mut s = parsed.positive_terms.join("\x1f");
    if !parsed.ordered_pairs.is_empty() {
        s.push('\x1e');
        for (a, b) in &parsed.ordered_pairs {
            s.push_str(&format!("{a}>{b},"));
        }
    }
    s
}

/// 单书排除检查（快速短路）。
fn book_matches_exclusion(
    library_root: &Path,
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    strictness: ExclusionStrictness,
) -> bool {
    let full_path = crate::manifest::to_long_path(&library_root.join(&meta.relative_path));

    if meta.format == "txt" && (meta.is_utf8 || meta.is_gb18030) {
        let Ok(file) = File::open(&full_path) else {
            return false;
        };
        let Ok(file_meta) = file.metadata() else {
            return false;
        };
        if file_meta.len() == 0 {
            return false;
        }
        let Ok(mmap) = (unsafe { Mmap::map(&file) }) else {
            return false;
        };
        let raw_all: &[u8] = mmap.as_ref();
        if meta.is_utf8 {
            let raw = raw_all.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw_all);
            return utf8_matches_exclusion(raw, matchers, strictness);
        }
        return gb18030_matches_exclusion(raw_all, matchers, strictness);
    }

    let Ok(extracted) = crate::format::extract_index_text(&full_path) else {
        return false;
    };
    if extracted.text.is_empty() {
        return false;
    }
    utf8_matches_exclusion(extracted.text.as_bytes(), matchers, strictness)
}

fn utf8_matches_exclusion(
    raw: &[u8],
    matchers: &QueryMatchers<'_>,
    strictness: ExclusionStrictness,
) -> bool {
    if strictness == ExclusionStrictness::Literal {
        return matchers.find_single_utf8(raw).is_some();
    }

    let needle_len = matchers.terms[0].len();
    let mut last_para_end = 0usize;
    let mut sampled = 0usize;
    let mut matched = false;

    matchers.for_each_single_utf8(raw, |pos| {
        if pos < last_para_end {
            return true;
        }
        let (p_start, p_end) = find_paragraph_bounds(raw, pos, pos + needle_len);
        last_para_end = p_end;
        sampled += 1;

        let assessment =
            assess_utf8_paragraph_best_single(raw, p_start, p_end, matchers, needle_len);
        if assessment.kind.is_real_content() {
            matched = true;
            return false;
        }
        sampled < MAX_SAMPLED_WINDOWS_PER_BOOK
    });
    matched
}

fn gb18030_matches_exclusion(
    raw: &[u8],
    matchers: &QueryMatchers<'_>,
    strictness: ExclusionStrictness,
) -> bool {
    let gb_len = matchers.gb_terms[0].len();
    let utf8_len = matchers.terms[0].len();
    let mut last_win_end = 0usize;
    let mut sampled = 0usize;
    let mut matched = false;

    matchers.for_each_single_gb(raw, |pos| {
        if pos < last_win_end {
            return true;
        }
        let (win_start, win_end) = find_gb18030_safe_window(raw, pos, pos + gb_len);
        let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);
        let Some(utf8_pos) = matchers.find_single_utf8(decoded.as_bytes()) else {
            return true;
        };
        if strictness == ExclusionStrictness::Literal {
            matched = true;
            return false;
        }
        last_win_end = win_end;
        sampled += 1;
        let (prev_line, para_line, next_line, _) =
            extract_utf8_line_with_neighbors(&decoded, utf8_pos);
        let near_edge = prev_line.is_empty()
            || next_line.is_empty()
            || is_chapter_title_line(prev_line)
            || is_chapter_title_line(next_line);
        let assessment = assess_str_paragraph_best_single(
            prev_line, para_line, next_line, matchers, utf8_len, near_edge,
        );
        if assessment.kind.is_real_content() {
            matched = true;
            return false;
        }
        sampled < MAX_SAMPLED_WINDOWS_PER_BOOK
    });
    matched
}

/// 高级单书精扫入口（UTF-8 / GB18030 零拷贝直扫，其他格式按需提取）。
fn scan_book_advanced(
    library_root: &Path,
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    options: &SearchOptions,
) -> Option<ScannedBookOutcome> {
    let full_path = crate::manifest::to_long_path(&library_root.join(&meta.relative_path));

    if meta.format == "txt" && (meta.is_utf8 || meta.is_gb18030) {
        let file = File::open(&full_path).ok()?;
        let file_len = file.metadata().ok()?.len();
        if file_len == 0 {
            return None;
        }
        let mmap = unsafe { Mmap::map(&file).ok()? };
        let raw_all: &[u8] = mmap.as_ref();

        if meta.is_utf8 {
            let raw = raw_all.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw_all);
            return scan_utf8_advanced(raw, meta, matchers, options);
        }
        return scan_gb18030_advanced(raw_all, meta, matchers, options);
    }

    let extracted = crate::format::extract_index_text(&full_path).ok()?;
    if extracted.text.is_empty() {
        return None;
    }
    scan_utf8_advanced(extracted.text.as_bytes(), meta, matchers, options)
}

#[derive(Default)]
struct EvidenceCollector {
    real_hits: u32,
    folded_mentions: u32,
    real_snippets: Vec<(f64, usize, SnippetEvidence)>,
    folded_snippets: Vec<(f64, usize, SnippetEvidence)>,
}

impl EvidenceCollector {
    fn push(
        &mut self,
        byte_anchor: usize,
        snippet: SnippetEvidence,
        banter_mode: BanterFilterMode,
        max_snippets: usize,
    ) {
        if banter_mode == BanterFilterMode::FilterBanter && snippet.reality_kind.is_author_note() {
            return;
        }

        let is_real =
            banter_mode == BanterFilterMode::IncludeAll || snippet.reality_kind.is_real_content();
        let quality = snippet.reality_score as f64 * snippet.proximity_score as f64;

        if is_real {
            self.real_hits += 1;
            insert_top_snippet(
                &mut self.real_snippets,
                quality,
                byte_anchor,
                snippet,
                max_snippets,
            );
        } else {
            self.folded_mentions += 1;
            insert_top_snippet(
                &mut self.folded_snippets,
                quality,
                byte_anchor,
                snippet,
                max_snippets.min(2),
            );
        }
    }

    fn should_early_stop(&self, banter_mode: BanterFilterMode) -> bool {
        if banter_mode == BanterFilterMode::IncludeAll {
            return self.real_hits >= EARLY_STOP_REAL_HITS as u32;
        }
        // 需要收集到足够高质量的真实叙事/实情命中才提前终止
        let strong_count = self
            .real_snippets
            .iter()
            .filter(|(_, _, s)| s.reality_score >= 0.75)
            .count();
        self.real_hits >= EARLY_STOP_REAL_HITS as u32 && strong_count >= EARLY_STOP_REAL_HITS.min(2)
    }

    fn finalize(mut self, meta: &BookMeta) -> Option<ScannedBookOutcome> {
        if self.real_hits > 0 && !self.real_snippets.is_empty() {
            self.real_snippets
                .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let best_quality = self.real_snippets[0].0.max(0.25);
            let best_reality = self.real_snippets[0].2.reality_kind;
            let total_mentions = self.real_hits + self.folded_mentions;
            let freq_factor = 1.0 + 0.35 * (1.0 + self.real_hits as f64).ln();
            let ratio = self.real_hits as f64 / total_mentions.max(1) as f64;
            let ratio_bonus = 0.75 + 0.25 * ratio;
            let score = 60.0 * best_quality * freq_factor * ratio_bonus;

            let snippets = self.real_snippets.into_iter().map(|(_, _, s)| s).collect();

            return Some(ScannedBookOutcome {
                book_match: BookSearchMatch {
                    book_id: meta.book_id,
                    relative_path: meta.relative_path.clone(),
                    score,
                    real_hit_count: self.real_hits,
                    mention_count: total_mentions,
                    best_reality,
                    folded_banter: false,
                    snippets,
                },
            });
        }

        if self.folded_mentions > 0 && !self.folded_snippets.is_empty() {
            self.folded_snippets
                .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let best_quality = self.folded_snippets[0].0.max(0.05);
            let best_reality = self.folded_snippets[0].2.reality_kind;
            let score =
                10.0 * best_quality * (1.0 + 0.2 * (1.0 + self.folded_mentions as f64).ln());
            let snippets = self
                .folded_snippets
                .into_iter()
                .map(|(_, _, s)| s)
                .collect();

            return Some(ScannedBookOutcome {
                book_match: BookSearchMatch {
                    book_id: meta.book_id,
                    relative_path: meta.relative_path.clone(),
                    score,
                    real_hit_count: 0,
                    mention_count: self.folded_mentions,
                    best_reality,
                    folded_banter: true,
                    snippets,
                },
            });
        }

        None
    }
}

fn insert_top_snippet(
    list: &mut Vec<(f64, usize, SnippetEvidence)>,
    quality: f64,
    byte_anchor: usize,
    snippet: SnippetEvidence,
    cap: usize,
) {
    // 同一自然段或完全重复文本去重，保留更优片段；不同段落/章节各自保留
    if let Some(existing) = list.iter_mut().find(|(_, anchor, ev)| {
        *anchor == byte_anchor
            || (ev.chapter_title == snippet.chapter_title
                && ev.paragraph_text == snippet.paragraph_text)
    }) {
        if quality > existing.0 {
            *existing = (quality, byte_anchor, snippet);
        }
        return;
    }

    if list.len() < cap {
        list.push((quality, byte_anchor, snippet));
        return;
    }

    if let Some((min_idx, &(min_q, _, _))) = list
        .iter()
        .enumerate()
        .min_by(|a, b| a.1 .0.total_cmp(&b.1 .0))
    {
        if quality > min_q {
            list[min_idx] = (quality, byte_anchor, snippet);
        }
    }
}

fn scan_utf8_advanced(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    options: &SearchOptions,
) -> Option<ScannedBookOutcome> {
    if matchers.is_single() {
        scan_utf8_single_advanced(raw, meta, matchers, options)
    } else if options.proximity_mode == ProximityMode::SceneWindow {
        scan_utf8_multi_proximity(raw, meta, matchers, options)
    } else {
        scan_utf8_multi_whole_book(raw, meta, matchers, options)
    }
}

fn scan_utf8_single_advanced(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    options: &SearchOptions,
) -> Option<ScannedBookOutcome> {
    let needle_len = matchers.terms[0].len();
    let mut collector = EvidenceCollector::default();
    let mut last_para_end = 0usize;
    let mut sampled = 0usize;

    matchers.for_each_single_utf8(raw, |pos| {
        if pos < last_para_end {
            return true;
        }
        let (p_start, p_end) = find_paragraph_bounds(raw, pos, pos + needle_len);
        last_para_end = p_end;
        sampled += 1;

        let para_slice = trim_ascii_cr(&raw[p_start..p_end]);
        let para_str = String::from_utf8_lossy(para_slice);
        let (prev_para, next_para, near_edge) =
            extract_utf8_neighbor_paragraphs(raw, p_start, p_end);

        let (best_rel_pos, assessment) = assess_str_paragraph_best_single_with_pos(
            &prev_para, &para_str, &next_para, matchers, needle_len, near_edge,
        );
        let (paragraph_text, match_byte_ranges) =
            build_snippet_and_ranges(&para_str, best_rel_pos, matchers, MAX_SNIPPET_CHARS);
        if match_byte_ranges.is_empty() {
            return true;
        }

        let chapter_title = find_chapter_title_utf8(raw, p_start);
        collector.push(
            p_start,
            SnippetEvidence {
                chapter_title,
                paragraph_text,
                match_byte_ranges,
                reality_kind: assessment.kind,
                reality_score: assessment.score,
                proximity_score: 1.0,
            },
            options.banter_mode,
            options.max_snippets_per_book,
        );

        !(collector.should_early_stop(options.banter_mode)
            || sampled >= MAX_SAMPLED_WINDOWS_PER_BOOK)
    });

    collector.finalize(meta)
}

fn scan_utf8_multi_proximity(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    options: &SearchOptions,
) -> Option<ScannedBookOutcome> {
    let ac = matchers.utf8_multi.as_ref()?;
    let term_count = matchers.terms.len();
    let max_window_bytes = options.window_chars.saturating_mul(4).max(256);

    // 每个词维护当前滑动窗口内最近的若干偏移（用于支持精确顺序 `>>` 与紧致窗口）
    let mut recent: Vec<VecDeque<(usize, usize)>> = vec![VecDeque::new(); term_count];
    let mut collector = EvidenceCollector::default();
    let mut last_eval_end = 0usize;
    let mut sampled = 0usize;

    for m in ac.find_overlapping_iter(raw) {
        let pid = m.pattern().as_usize();
        let start = m.start();
        let end = m.end();

        let q = &mut recent[pid];
        if q.len() >= 12 {
            q.pop_front();
        }
        q.push_back((start, end));

        // 淘汰过期的旧出现位置
        let cutoff = start.saturating_sub(max_window_bytes);
        for slot in &mut recent {
            while let Some(&(_, old_end)) = slot.front() {
                if old_end < cutoff {
                    slot.pop_front();
                } else {
                    break;
                }
            }
        }

        if recent.iter().any(VecDeque::is_empty) {
            continue;
        }

        // 查找满足窗口且满足顺序约束的最紧凑一组偏移
        let Some(chosen) =
            pick_valid_window_tuple(&recent, &matchers.ordered_pairs, max_window_bytes)
        else {
            continue;
        };

        let win_start = chosen.iter().map(|&(s, _)| s).min().unwrap();
        let win_end = chosen.iter().map(|&(_, e)| e).max().unwrap();

        if win_start < last_eval_end {
            continue;
        }

        // 精确核对 Unicode 字符跨度 <= options.window_chars
        let span_str = String::from_utf8_lossy(&raw[win_start..win_end]);
        if span_str.chars().count() > options.window_chars {
            continue;
        }

        let (p_start, p_end) = find_paragraph_bounds(raw, win_start, win_end);
        let para_slice = trim_ascii_cr(&raw[p_start..p_end]);
        let para_str = String::from_utf8_lossy(para_slice);
        let (prev_para, next_para, near_edge) =
            extract_utf8_neighbor_paragraphs(raw, p_start, p_end);

        // 将组合中每个词在 para_str 内的区间映射出来做逐项真实度核验
        let rel_ranges: Vec<(usize, usize)> = chosen
            .iter()
            .filter_map(|&(s, e)| {
                let rs = s.checked_sub(p_start)?;
                let re = e.checked_sub(p_start)?;
                if re <= para_str.len()
                    && para_str.is_char_boundary(rs)
                    && para_str.is_char_boundary(re)
                {
                    Some((rs, re))
                } else {
                    None
                }
            })
            .collect();

        let assessment =
            assess_hit_reality(&prev_para, &para_str, &next_para, &rel_ranges, near_edge);
        let prox_score = compute_proximity_score(&span_str);
        let focus = win_start.saturating_sub(p_start);
        let (paragraph_text, match_byte_ranges) =
            build_snippet_and_ranges(&para_str, focus, matchers, MAX_MULTI_SNIPPET_CHARS);
        if match_byte_ranges.is_empty() {
            continue;
        }

        last_eval_end = p_end;
        sampled += 1;

        let chapter_title = find_chapter_title_utf8(raw, p_start);
        collector.push(
            p_start,
            SnippetEvidence {
                chapter_title,
                paragraph_text,
                match_byte_ranges,
                reality_kind: assessment.kind,
                reality_score: assessment.score,
                proximity_score: prox_score,
            },
            options.banter_mode,
            options.max_snippets_per_book,
        );

        if collector.should_early_stop(options.banter_mode)
            || sampled >= MAX_SAMPLED_WINDOWS_PER_BOOK
        {
            break;
        }
    }

    collector.finalize(meta)
}

fn scan_utf8_multi_whole_book(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    options: &SearchOptions,
) -> Option<ScannedBookOutcome> {
    let ac = matchers.utf8_multi.as_ref()?;
    let term_count = matchers.terms.len();

    let mut any_earliest = vec![usize::MAX; term_count];
    let mut any_latest = vec![0usize; term_count];
    let mut any_seen = vec![false; term_count];

    let mut real_earliest = vec![usize::MAX; term_count];
    let mut real_latest = vec![0usize; term_count];
    let mut real_seen = vec![false; term_count];

    let mut best_real_para: Option<(usize, f32, usize, usize, usize, HitRealityKind)> = None;
    let mut best_folded_para: Option<(usize, f32, usize, usize, usize, HitRealityKind)> = None;

    let mut cur_para: Option<(usize, usize)> = None;
    let mut cur_terms: Vec<(usize, usize, usize)> = Vec::new();
    let mut evaluated_paras = 0usize;

    let flush_para =
        |p_start: usize,
         p_end: usize,
         terms_in_para: &[(usize, usize, usize)],
         any_seen: &mut [bool],
         any_earliest: &mut [usize],
         any_latest: &mut [usize],
         real_seen: &mut [bool],
         real_earliest: &mut [usize],
         real_latest: &mut [usize],
         best_real: &mut Option<(usize, f32, usize, usize, usize, HitRealityKind)>,
         best_folded: &mut Option<(usize, f32, usize, usize, usize, HitRealityKind)>| {
            if terms_in_para.is_empty() {
                return;
            }
            let para_slice = trim_ascii_cr(&raw[p_start..p_end]);
            let para_str = String::from_utf8_lossy(para_slice);
            let (prev_para, next_para, near_edge) =
                extract_utf8_neighbor_paragraphs(raw, p_start, p_end);

            let mut distinct_real = vec![false; term_count];
            let mut distinct_any = vec![false; term_count];
            let mut worst_real = RealityAssessment::from_kind(HitRealityKind::Narration);
            let mut best_any_assessment = RealityAssessment::from_kind(HitRealityKind::AuthorNote);
            let mut first_pos = terms_in_para[0].1;

            for &(pid, s, e) in terms_in_para {
                let rs = s.saturating_sub(p_start);
                let re = e.saturating_sub(p_start);
                if re > para_str.len()
                    || !para_str.is_char_boundary(rs)
                    || !para_str.is_char_boundary(re)
                {
                    continue;
                }
                let a =
                    assess_hit_reality(&prev_para, &para_str, &next_para, &[(rs, re)], near_edge);
                if options.banter_mode == BanterFilterMode::FilterBanter && a.kind.is_author_note()
                {
                    continue;
                }

                if !distinct_any[pid] {
                    distinct_any[pid] = true;
                }
                any_seen[pid] = true;
                any_earliest[pid] = any_earliest[pid].min(s);
                any_latest[pid] = any_latest[pid].max(s);
                if a.score > best_any_assessment.score {
                    best_any_assessment = a;
                    first_pos = s;
                }

                let is_real =
                    options.banter_mode == BanterFilterMode::IncludeAll || a.kind.is_real_content();
                if is_real {
                    distinct_real[pid] = true;
                    real_seen[pid] = true;
                    real_earliest[pid] = real_earliest[pid].min(s);
                    real_latest[pid] = real_latest[pid].max(s);
                    if a.score < worst_real.score {
                        worst_real = a;
                    }
                }
            }

            let real_d = distinct_real.iter().filter(|&&b| b).count();
            if real_d > 0 {
                let cand = (
                    real_d,
                    worst_real.score,
                    first_pos,
                    p_start,
                    p_end,
                    worst_real.kind,
                );
                let replace = match best_real {
                    None => true,
                    Some(old) => cand.0 > old.0 || (cand.0 == old.0 && cand.1 > old.1),
                };
                if replace {
                    *best_real = Some(cand);
                }
            } else {
                let any_d = distinct_any.iter().filter(|&&b| b).count();
                if any_d > 0 {
                    let cand = (
                        any_d,
                        best_any_assessment.score,
                        first_pos,
                        p_start,
                        p_end,
                        best_any_assessment.kind,
                    );
                    let replace = match best_folded {
                        None => true,
                        Some(old) => cand.0 > old.0 || (cand.0 == old.0 && cand.1 > old.1),
                    };
                    if replace {
                        *best_folded = Some(cand);
                    }
                }
            }
        };

    for m in ac.find_overlapping_iter(raw) {
        let in_same = cur_para.is_some_and(|(ps, pe)| m.start() >= ps && m.end() <= pe);
        if !in_same {
            if let Some((ps, pe)) = cur_para {
                flush_para(
                    ps,
                    pe,
                    &cur_terms,
                    &mut any_seen,
                    &mut any_earliest,
                    &mut any_latest,
                    &mut real_seen,
                    &mut real_earliest,
                    &mut real_latest,
                    &mut best_real_para,
                    &mut best_folded_para,
                );
                evaluated_paras += 1;
            }
            let (ps, pe) = find_paragraph_bounds(raw, m.start(), m.end());
            cur_para = Some((ps, pe));
            cur_terms.clear();
        }
        if cur_terms.len() < 16 {
            cur_terms.push((m.pattern().as_usize(), m.start(), m.end()));
        }

        // 所有词都已真实命中且满足顺序约束，并且已找到同段满命中时提前终止
        if evaluated_paras >= MAX_SAMPLED_WINDOWS_PER_BOOK * 4
            && real_seen.iter().all(|&b| b)
            && order_holds_whole_book(&matchers.ordered_pairs, &real_earliest, &real_latest)
        {
            break;
        }
    }

    if let Some((ps, pe)) = cur_para {
        flush_para(
            ps,
            pe,
            &cur_terms,
            &mut any_seen,
            &mut any_earliest,
            &mut any_latest,
            &mut real_seen,
            &mut real_earliest,
            &mut real_latest,
            &mut best_real_para,
            &mut best_folded_para,
        );
    }

    let real_all_match = real_seen.iter().all(|&b| b)
        && order_holds_whole_book(&matchers.ordered_pairs, &real_earliest, &real_latest);
    let any_all_match = any_seen.iter().all(|&b| b)
        && order_holds_whole_book(&matchers.ordered_pairs, &any_earliest, &any_latest);

    if !any_all_match {
        return None;
    }

    let (folded_banter, chosen) = if real_all_match {
        (false, best_real_para?)
    } else if options.banter_mode == BanterFilterMode::FilterBanter {
        (true, best_folded_para.or(best_real_para)?)
    } else {
        (false, best_real_para.or(best_folded_para)?)
    };

    let (distinct_cnt, r_score, focus_pos, p_start, p_end, r_kind) = chosen;
    let para_slice = trim_ascii_cr(&raw[p_start..p_end]);
    let para_str = String::from_utf8_lossy(para_slice);
    let (paragraph_text, match_byte_ranges) = build_snippet_and_ranges(
        &para_str,
        focus_pos.saturating_sub(p_start),
        matchers,
        MAX_SNIPPET_CHARS,
    );
    if match_byte_ranges.is_empty() {
        return None;
    }
    let chapter_title = find_chapter_title_utf8(raw, p_start);
    let prox_score = if distinct_cnt == term_count {
        0.9
    } else {
        0.55
    };
    let score = if folded_banter {
        10.0 * r_score as f64
    } else {
        50.0 * r_score as f64 * prox_score as f64
    };

    Some(ScannedBookOutcome {
        book_match: BookSearchMatch {
            book_id: meta.book_id,
            relative_path: meta.relative_path.clone(),
            score,
            real_hit_count: if folded_banter { 0 } else { 1 },
            mention_count: 1,
            best_reality: r_kind,
            folded_banter,
            snippets: vec![SnippetEvidence {
                chapter_title,
                paragraph_text,
                match_byte_ranges,
                reality_kind: r_kind,
                reality_score: r_score,
                proximity_score: prox_score,
            }],
        },
    })
}

fn scan_gb18030_advanced(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
    options: &SearchOptions,
) -> Option<ScannedBookOutcome> {
    if matchers.is_single() {
        let gb_len = matchers.gb_terms[0].len();
        let utf8_len = matchers.terms[0].len();

        let mut collector = EvidenceCollector::default();
        let mut last_win_end = 0usize;
        let mut sampled = 0usize;

        matchers.for_each_single_gb(raw, |pos| {
            if pos < last_win_end {
                return true;
            }
            let (win_start, win_end) = find_gb18030_safe_window(raw, pos, pos + gb_len);
            let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);
            let Some(utf8_pos) = matchers.find_single_utf8(decoded.as_bytes()) else {
                return true;
            };
            last_win_end = win_end;
            sampled += 1;

            let (prev_line, para_line, next_line, _) =
                extract_utf8_line_with_neighbors(&decoded, utf8_pos);
            let near_edge = prev_line.is_empty()
                || next_line.is_empty()
                || is_chapter_title_line(prev_line)
                || is_chapter_title_line(next_line);
            let (best_rel_pos, assessment) = assess_str_paragraph_best_single_with_pos(
                prev_line, para_line, next_line, matchers, utf8_len, near_edge,
            );
            let (paragraph_text, match_byte_ranges) =
                build_snippet_and_ranges(para_line, best_rel_pos, matchers, MAX_SNIPPET_CHARS);
            if match_byte_ranges.is_empty() {
                return true;
            }

            let chapter_title = find_chapter_title_gb18030(raw, win_start);
            collector.push(
                win_start,
                SnippetEvidence {
                    chapter_title,
                    paragraph_text,
                    match_byte_ranges,
                    reality_kind: assessment.kind,
                    reality_score: assessment.score,
                    proximity_score: 1.0,
                },
                options.banter_mode,
                options.max_snippets_per_book,
            );

            !(collector.should_early_stop(options.banter_mode)
                || sampled >= MAX_SAMPLED_WINDOWS_PER_BOOK)
        });
        return collector.finalize(meta);
    }

    // 多词 GB18030：局部窗口解码 + 与 UTF-8 相同的邻近/顺序/抗吐槽判定
    let gb_ac = matchers.gb_multi.as_ref()?;
    let utf8_ac = matchers.utf8_multi.as_ref()?;
    let term_count = matchers.terms.len();
    let max_gb_window_bytes = options.window_chars.saturating_mul(2).max(256);

    if options.proximity_mode == ProximityMode::SceneWindow {
        let mut recent: Vec<VecDeque<(usize, usize)>> = vec![VecDeque::new(); term_count];
        let mut collector = EvidenceCollector::default();
        let mut last_win_end = 0usize;
        let mut sampled = 0usize;

        for m in gb_ac.find_overlapping_iter(raw) {
            let pid = m.pattern().as_usize();
            let q = &mut recent[pid];
            if q.len() >= 12 {
                q.pop_front();
            }
            q.push_back((m.start(), m.end()));

            let cutoff = m.start().saturating_sub(max_gb_window_bytes);
            for slot in &mut recent {
                while let Some(&(_, old_end)) = slot.front() {
                    if old_end < cutoff {
                        slot.pop_front();
                    } else {
                        break;
                    }
                }
            }
            if recent.iter().any(VecDeque::is_empty) {
                continue;
            }

            let Some(chosen) =
                pick_valid_window_tuple(&recent, &matchers.ordered_pairs, max_gb_window_bytes)
            else {
                continue;
            };
            let raw_start = chosen.iter().map(|&(s, _)| s).min().unwrap();
            let raw_end = chosen.iter().map(|&(_, e)| e).max().unwrap();
            if raw_start < last_win_end {
                continue;
            }

            let (win_start, win_end) = find_gb18030_safe_window(raw, raw_start, raw_end);
            let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);

            // 在解码后的 UTF-8 窗口内做严格验证（防 GBK 跨字假命中）
            let mut u_recent: Vec<VecDeque<(usize, usize)>> = vec![VecDeque::new(); term_count];
            for um in utf8_ac.find_overlapping_iter(decoded.as_bytes()) {
                let upid = um.pattern().as_usize();
                if u_recent[upid].len() < 12 {
                    u_recent[upid].push_back((um.start(), um.end()));
                }
            }
            if u_recent.iter().any(VecDeque::is_empty) {
                continue;
            }
            let Some(u_chosen) = pick_valid_window_tuple(
                &u_recent,
                &matchers.ordered_pairs,
                options.window_chars.saturating_mul(4).max(256),
            ) else {
                continue;
            };
            let u_start = u_chosen.iter().map(|&(s, _)| s).min().unwrap();
            let u_end = u_chosen.iter().map(|&(_, e)| e).max().unwrap();
            let span_str = &decoded[u_start..u_end];
            if span_str.chars().count() > options.window_chars {
                continue;
            }

            let (p_start, p_end) = find_paragraph_bounds(decoded.as_bytes(), u_start, u_end);
            let para_str = decoded[p_start..p_end].trim_matches('\r');
            let (prev_para, next_para, near_edge) =
                extract_utf8_neighbor_paragraphs(decoded.as_bytes(), p_start, p_end);
            let rel_ranges: Vec<(usize, usize)> = u_chosen
                .iter()
                .filter_map(|&(s, e)| {
                    let rs = s.checked_sub(p_start)?;
                    let re = e.checked_sub(p_start)?;
                    if re <= para_str.len()
                        && para_str.is_char_boundary(rs)
                        && para_str.is_char_boundary(re)
                    {
                        Some((rs, re))
                    } else {
                        None
                    }
                })
                .collect();
            let assessment =
                assess_hit_reality(&prev_para, para_str, &next_para, &rel_ranges, near_edge);
            let prox_score = compute_proximity_score(span_str);
            let (paragraph_text, match_byte_ranges) = build_snippet_and_ranges(
                para_str,
                u_start.saturating_sub(p_start),
                matchers,
                MAX_MULTI_SNIPPET_CHARS,
            );
            if match_byte_ranges.is_empty() {
                continue;
            }

            last_win_end = win_end;
            sampled += 1;
            let chapter_title = find_chapter_title_gb18030(raw, win_start);
            collector.push(
                win_start,
                SnippetEvidence {
                    chapter_title,
                    paragraph_text,
                    match_byte_ranges,
                    reality_kind: assessment.kind,
                    reality_score: assessment.score,
                    proximity_score: prox_score,
                },
                options.banter_mode,
                options.max_snippets_per_book,
            );

            if collector.should_early_stop(options.banter_mode)
                || sampled >= MAX_SAMPLED_WINDOWS_PER_BOOK
            {
                break;
            }
        }
        return collector.finalize(meta);
    }

    // WholeBook 模式的 GB18030 回退：按需解码整本（仅全书共现且明确请求时）
    let (decoded, _, _) = GB18030.decode(raw);
    scan_utf8_multi_whole_book(decoded.as_bytes(), meta, matchers, options)
}

/// 在每个词的候选偏移队列中，寻找满足全部 `ordered_pairs` 且字节跨度 `<= max_bytes` 的最紧凑组合。
fn pick_valid_window_tuple(
    recent: &[VecDeque<(usize, usize)>],
    ordered_pairs: &[(usize, usize)],
    max_bytes: usize,
) -> Option<Vec<(usize, usize)>> {
    let k = recent.len();
    if ordered_pairs.is_empty() {
        let mut chosen = Vec::with_capacity(k);
        let mut min_s = usize::MAX;
        let mut max_e = 0usize;
        for slot in recent {
            let &(s, e) = slot.back()?;
            min_s = min_s.min(s);
            max_e = max_e.max(e);
            chosen.push((s, e));
        }
        if max_e.saturating_sub(min_s) <= max_bytes {
            return Some(chosen);
        }
        return None;
    }

    // 有序约束回溯（term_count 通常 2..=6，每词队列 <= 12，剪枝极快）
    struct WindowSearchCtx<'a> {
        recent: &'a [VecDeque<(usize, usize)>],
        ordered_pairs: &'a [(usize, usize)],
        max_bytes: usize,
        cur: Vec<(usize, usize)>,
        best: Option<(usize, Vec<(usize, usize)>)>,
    }

    fn dfs(ctx: &mut WindowSearchCtx<'_>, idx: usize, cur_min: usize, cur_max: usize) {
        if idx == ctx.recent.len() {
            let span = cur_max.saturating_sub(cur_min);
            if span <= ctx.max_bytes && ctx.best.as_ref().is_none_or(|(b, _)| span < *b) {
                ctx.best = Some((span, ctx.cur.clone()));
            }
            return;
        }
        let entries_len = ctx.recent[idx].len();
        for rev_i in (0..entries_len).rev() {
            let (s, e) = ctx.recent[idx][rev_i];
            let mut ok = true;
            for &(a, b) in ctx.ordered_pairs {
                if b == idx && a < idx && ctx.cur[a].0 >= s {
                    ok = false;
                    break;
                }
                if a == idx && b < idx && s >= ctx.cur[b].0 {
                    ok = false;
                    break;
                }
            }
            if !ok {
                continue;
            }
            let next_min = cur_min.min(s);
            let next_max = cur_max.max(e);
            if next_max.saturating_sub(next_min) > ctx.max_bytes {
                continue;
            }
            ctx.cur[idx] = (s, e);
            dfs(ctx, idx + 1, next_min, next_max);
        }
    }

    let mut ctx = WindowSearchCtx {
        recent,
        ordered_pairs,
        max_bytes,
        cur: vec![(0usize, 0usize); k],
        best: None,
    };
    dfs(&mut ctx, 0, usize::MAX, 0);
    ctx.best.map(|(_, v)| v)
}

fn order_holds_whole_book(
    ordered_pairs: &[(usize, usize)],
    earliest: &[usize],
    latest: &[usize],
) -> bool {
    ordered_pairs.iter().all(|&(a, b)| earliest[a] < latest[b])
}

fn compute_proximity_score(span: &str) -> f32 {
    let newlines = span.bytes().filter(|&b| b == b'\n').count();
    if newlines == 0 {
        if !span.contains(['。', '！', '!', '？', '?']) {
            1.0
        } else {
            0.92
        }
    } else if newlines == 1 {
        0.80
    } else {
        0.65
    }
}

fn assess_utf8_paragraph_best_single(
    raw: &[u8],
    p_start: usize,
    p_end: usize,
    matchers: &QueryMatchers<'_>,
    needle_len: usize,
) -> RealityAssessment {
    let para_slice = trim_ascii_cr(&raw[p_start..p_end]);
    let para_str = String::from_utf8_lossy(para_slice);
    let (prev_para, next_para, near_edge) = extract_utf8_neighbor_paragraphs(raw, p_start, p_end);
    assess_str_paragraph_best_single(
        &prev_para, &para_str, &next_para, matchers, needle_len, near_edge,
    )
}

fn assess_str_paragraph_best_single(
    prev_para: &str,
    para_str: &str,
    next_para: &str,
    matchers: &QueryMatchers<'_>,
    needle_len: usize,
    near_edge: bool,
) -> RealityAssessment {
    assess_str_paragraph_best_single_with_pos(
        prev_para, para_str, next_para, matchers, needle_len, near_edge,
    )
    .1
}

/// 同一段落中若出现多次单关键词（例如前半句否定、后半句真实发生），
/// 分别按分句评估并取真实度最高的一次，避免误杀同段内的真实剧情。
fn assess_str_paragraph_best_single_with_pos(
    prev_para: &str,
    para_str: &str,
    next_para: &str,
    matchers: &QueryMatchers<'_>,
    needle_len: usize,
    near_edge: bool,
) -> (usize, RealityAssessment) {
    let mut best_pos = 0usize;
    let mut best: Option<RealityAssessment> = None;
    let mut seen = 0usize;

    matchers.for_each_single_utf8(para_str.as_bytes(), |pos| {
        if pos + needle_len > para_str.len()
            || !para_str.is_char_boundary(pos)
            || !para_str.is_char_boundary(pos + needle_len)
        {
            return true;
        }
        seen += 1;
        let a = assess_hit_reality(
            prev_para,
            para_str,
            next_para,
            &[(pos, pos + needle_len)],
            near_edge,
        );
        if best.is_none_or(|old| a.score > old.score) {
            best = Some(a);
            best_pos = pos;
        }
        a.kind != HitRealityKind::Narration && seen < 8
    });

    (
        best_pos,
        best.unwrap_or_else(|| RealityAssessment::from_kind(HitRealityKind::Narration)),
    )
}

fn extract_utf8_neighbor_paragraphs(
    raw: &[u8],
    para_start: usize,
    para_end: usize,
) -> (String, String, bool) {
    let mut prev = String::new();
    let mut prev_pos = para_start;
    while prev_pos > 0 {
        let prev_end = prev_pos - 1;
        let search_floor = prev_end.saturating_sub(512);
        let prev_start = match memrchr(b'\n', &raw[search_floor..prev_end]) {
            Some(rel) => search_floor + rel + 1,
            None => search_floor,
        };
        let slice = trim_ascii_cr(&raw[prev_start..prev_end]);
        let s = String::from_utf8_lossy(slice);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            prev = trimmed.to_string();
            break;
        }
        prev_pos = prev_start;
    }

    let mut next = String::new();
    let mut next_pos = para_end;
    while next_pos < raw.len() {
        let line_start = next_pos + 1;
        if line_start >= raw.len() {
            break;
        }
        let search_ceil = (line_start + 512).min(raw.len());
        let line_end = match memchr(b'\n', &raw[line_start..search_ceil]) {
            Some(rel) => line_start + rel,
            None => search_ceil,
        };
        let slice = trim_ascii_cr(&raw[line_start..line_end]);
        let s = String::from_utf8_lossy(slice);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            next = trimmed.to_string();
            break;
        }
        next_pos = line_end;
    }

    let near_edge = prev.is_empty()
        || next.is_empty()
        || is_chapter_title_line(&prev)
        || is_chapter_title_line(&next);

    (prev, next, near_edge)
}

fn extract_utf8_line_with_neighbors(decoded: &str, utf8_pos: usize) -> (&str, &str, &str, usize) {
    let bytes = decoded.as_bytes();
    let line_start = match memrchr(b'\n', &bytes[..utf8_pos]) {
        Some(nl) => nl + 1,
        None => 0,
    };
    let line_end = match memchr(b'\n', &bytes[utf8_pos..]) {
        Some(rel_nl) => utf8_pos + rel_nl,
        None => bytes.len(),
    };
    let line = decoded[line_start..line_end].trim_end_matches('\r');

    let prev_line = if line_start > 1 {
        decoded[..line_start - 1]
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
    } else {
        ""
    };
    let next_line = if line_end + 1 < decoded.len() {
        decoded[line_end + 1..]
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
    } else {
        ""
    };

    (
        prev_line,
        line,
        next_line,
        utf8_pos.saturating_sub(line_start),
    )
}

fn sample_utf8_passages(raw: &[u8], cap: usize, filter_banter: bool) -> Vec<CandidatePassage> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cap);
    let probes = (cap * 2).max(8);
    let mut seen_starts = Vec::with_capacity(cap);

    for i in 0..probes {
        if out.len() >= cap {
            break;
        }
        let anchor = if probes <= 1 {
            0
        } else {
            (raw.len().saturating_sub(1) * i) / (probes - 1)
        };
        // 从锚点起向后扫描最多 8KB 找一段长度合适（>= 24 字）且非作者附言的叙事段
        let scan_end = (anchor + 8192).min(raw.len());
        let mut cursor = if anchor == 0 {
            0
        } else {
            match memchr(b'\n', &raw[anchor..scan_end]) {
                Some(rel) => anchor + rel + 1,
                None => anchor,
            }
        };

        for _ in 0..16 {
            if cursor >= scan_end {
                break;
            }
            let line_end = match memchr(b'\n', &raw[cursor..scan_end]) {
                Some(rel) => cursor + rel,
                None => scan_end,
            };
            let line_bytes = trim_ascii_cr(&raw[cursor..line_end]);
            let next_cursor = (line_end + 1).min(raw.len());

            if line_bytes.len() >= 36 && !seen_starts.contains(&cursor) {
                let text_cow = String::from_utf8_lossy(line_bytes);
                let trimmed = text_cow.trim();
                let chars_cnt = trimmed.chars().count();
                if chars_cnt >= 20 && !is_chapter_title_line(trimmed) {
                    let (prev, next, near_edge) =
                        extract_utf8_neighbor_paragraphs(raw, cursor, line_end);
                    let mid_range = representative_probe_range(trimmed);
                    let assessment =
                        assess_hit_reality(&prev, trimmed, &next, &[mid_range], near_edge);
                    let keep = if filter_banter {
                        assessment.kind.is_real_content()
                    } else {
                        !assessment.kind.is_author_note()
                    };
                    if keep {
                        let clipped: String =
                            trimmed.chars().take(MAX_MULTI_SNIPPET_CHARS).collect();
                        let chapter_title = find_chapter_title_utf8(raw, cursor);
                        seen_starts.push(cursor);
                        out.push(CandidatePassage {
                            chapter_title,
                            text: clipped,
                            reality_kind: assessment.kind,
                            reality_score: assessment.score,
                        });
                        break;
                    }
                }
            }
            cursor = next_cursor;
        }
    }
    out
}

fn sample_gb18030_passages(raw: &[u8], cap: usize, filter_banter: bool) -> Vec<CandidatePassage> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cap);
    let probes = (cap * 2).max(8);
    let mut seen_starts = Vec::with_capacity(cap);

    for i in 0..probes {
        if out.len() >= cap {
            break;
        }
        let anchor = if probes <= 1 {
            0
        } else {
            (raw.len().saturating_sub(1) * i) / (probes - 1)
        };
        let (win_start, win_end) =
            find_gb18030_safe_window(raw, anchor, (anchor + 256).min(raw.len()));
        if seen_starts.contains(&win_start) {
            continue;
        }
        let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);
        for line in decoded.lines() {
            let trimmed = line.trim();
            if trimmed.chars().count() < 20 || is_chapter_title_line(trimmed) {
                continue;
            }
            let mid_range = representative_probe_range(trimmed);
            let assessment = assess_hit_reality("", trimmed, "", &[mid_range], false);
            let keep = if filter_banter {
                assessment.kind.is_real_content()
            } else {
                !assessment.kind.is_author_note()
            };
            if keep {
                seen_starts.push(win_start);
                out.push(CandidatePassage {
                    chapter_title: find_chapter_title_gb18030(raw, win_start),
                    text: trimmed.chars().take(MAX_MULTI_SNIPPET_CHARS).collect(),
                    reality_kind: assessment.kind,
                    reality_score: assessment.score,
                });
                break;
            }
        }
    }
    out
}

fn representative_probe_range(s: &str) -> (usize, usize) {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let mid = chars.len() / 2;
    let start = chars[mid].0;
    let end = chars
        .get((mid + 4).min(chars.len()))
        .map(|&(b, _)| b)
        .unwrap_or(s.len());
    (start, end.max(start + chars[mid].1.len_utf8()))
}

/// 兼容旧版接口：单本候选小说字面精扫。
fn scan_book_for_hit(
    library_root: &Path,
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
) -> Option<SearchHitSnippet> {
    let full_path = crate::manifest::to_long_path(&library_root.join(&meta.relative_path));

    if meta.format == "txt" && (meta.is_utf8 || meta.is_gb18030) {
        let file = File::open(&full_path).ok()?;
        let file_len = file.metadata().ok()?.len();
        if file_len == 0 {
            return None;
        }
        let mmap = unsafe { Mmap::map(&file).ok()? };
        let raw_all: &[u8] = mmap.as_ref();

        if meta.is_utf8 {
            let raw = raw_all.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw_all);
            return scan_utf8_bytes(raw, meta, matchers);
        }
        return scan_gb18030_bytes(raw_all, meta, matchers);
    }

    let extracted = crate::format::extract_index_text(&full_path).ok()?;
    if extracted.text.is_empty() {
        return None;
    }
    scan_utf8_bytes(extracted.text.as_bytes(), meta, matchers)
}

fn scan_utf8_bytes(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
) -> Option<SearchHitSnippet> {
    let (match_pos, para_start, para_end) = if matchers.is_single() {
        let pos = matchers.find_single_utf8(raw)?;
        let (p_start, p_end) = find_paragraph_bounds(raw, pos, pos + matchers.terms[0].len());
        (pos, p_start, p_end)
    } else {
        let ac = matchers.utf8_multi.as_ref()?;
        let term_count = matchers.terms.len();
        let mut seen = vec![false; term_count];
        let mut seen_count = 0usize;

        let mut best_para: Option<(usize, usize, usize, usize)> = None;
        let mut cur_para_bounds: Option<(usize, usize)> = None;
        let mut cur_para_first_pos = 0usize;
        let mut cur_para_seen = vec![false; term_count];
        let mut cur_para_distinct = 0usize;

        for m in ac.find_overlapping_iter(raw) {
            let pid = m.pattern().as_usize();
            if !seen[pid] {
                seen[pid] = true;
                seen_count += 1;
            }

            let in_same_para =
                cur_para_bounds.is_some_and(|(ps, pe)| m.start() >= ps && m.end() <= pe);
            if !in_same_para {
                let (ps, pe) = find_paragraph_bounds(raw, m.start(), m.end());
                cur_para_bounds = Some((ps, pe));
                cur_para_first_pos = m.start();
                cur_para_seen.fill(false);
                cur_para_distinct = 0;
            }

            if !cur_para_seen[pid] {
                cur_para_seen[pid] = true;
                cur_para_distinct += 1;
                let (ps, pe) = cur_para_bounds.unwrap();
                let should_replace = match best_para {
                    None => true,
                    Some((best_d, _, _, _)) => cur_para_distinct > best_d,
                };
                if should_replace {
                    best_para = Some((cur_para_distinct, cur_para_first_pos, ps, pe));
                }
            }

            if seen_count == term_count && best_para.is_some_and(|(d, _, _, _)| d == term_count) {
                break;
            }
        }

        if seen_count < term_count {
            return None;
        }
        let (_, pos, p_start, p_end) = best_para?;
        (pos, p_start, p_end)
    };

    let para_slice = trim_ascii_cr(&raw[para_start..para_end]);
    let para_str = String::from_utf8_lossy(para_slice);
    let rel_match_offset = match_pos.saturating_sub(para_start);
    let (paragraph_text, match_byte_ranges) =
        build_snippet_and_ranges(&para_str, rel_match_offset, matchers, MAX_SNIPPET_CHARS);
    if match_byte_ranges.is_empty() {
        return None;
    }

    let chapter_title = find_chapter_title_utf8(raw, para_start);

    Some(SearchHitSnippet {
        book_id: meta.book_id,
        relative_path: meta.relative_path.clone(),
        chapter_title,
        paragraph_text,
        match_byte_ranges,
    })
}

fn scan_gb18030_bytes(
    raw: &[u8],
    meta: &BookMeta,
    matchers: &QueryMatchers<'_>,
) -> Option<SearchHitSnippet> {
    if matchers.is_single() {
        let gb_len = matchers.gb_terms[0].len();
        let mut found: Option<SearchHitSnippet> = None;

        matchers.for_each_single_gb(raw, |pos| {
            let (win_start, win_end) = find_gb18030_safe_window(raw, pos, pos + gb_len);
            let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);
            let Some(utf8_pos) = matchers.find_single_utf8(decoded.as_bytes()) else {
                return true;
            };

            let (para_str, rel_offset) = extract_utf8_line_around(&decoded, utf8_pos);
            let (paragraph_text, match_byte_ranges) =
                build_snippet_and_ranges(para_str, rel_offset, matchers, MAX_SNIPPET_CHARS);
            if match_byte_ranges.is_empty() {
                return true;
            }

            let chapter_title = find_chapter_title_gb18030(raw, win_start);
            found = Some(SearchHitSnippet {
                book_id: meta.book_id,
                relative_path: meta.relative_path.clone(),
                chapter_title,
                paragraph_text,
                match_byte_ranges,
            });
            false
        });
        found
    } else {
        let gb_ac = matchers.gb_multi.as_ref()?;
        let utf8_ac = matchers.utf8_multi.as_ref()?;
        let term_count = matchers.terms.len();

        struct GbMultiHit {
            distinct_terms: usize,
            win_start: usize,
            paragraph_text: String,
            match_byte_ranges: Vec<(usize, usize)>,
        }

        let mut seen = vec![false; term_count];
        let mut seen_count = 0usize;
        let mut best_hit: Option<GbMultiHit> = None;

        for m in gb_ac.find_overlapping_iter(raw) {
            let pid = m.pattern().as_usize();
            if seen[pid]
                && best_hit
                    .as_ref()
                    .is_some_and(|h| h.distinct_terms == term_count)
            {
                continue;
            }

            let (win_start, win_end) = find_gb18030_safe_window(raw, m.start(), m.end());
            let (decoded, _, _) = GB18030.decode(&raw[win_start..win_end]);

            let mut win_seen = vec![false; term_count];
            let mut win_distinct = 0usize;
            let mut first_utf8_pos = None;
            for um in utf8_ac.find_overlapping_iter(decoded.as_bytes()) {
                let upid = um.pattern().as_usize();
                if first_utf8_pos.is_none() {
                    first_utf8_pos = Some(um.start());
                }
                if !win_seen[upid] {
                    win_seen[upid] = true;
                    win_distinct += 1;
                }
                if !seen[upid] {
                    seen[upid] = true;
                    seen_count += 1;
                }
            }

            if let Some(utf8_pos) = first_utf8_pos {
                let should_update = match &best_hit {
                    None => true,
                    Some(best) => win_distinct > best.distinct_terms,
                };
                if should_update {
                    let (para_str, rel_offset) = extract_utf8_line_around(&decoded, utf8_pos);
                    let (paragraph_text, match_byte_ranges) =
                        build_snippet_and_ranges(para_str, rel_offset, matchers, MAX_SNIPPET_CHARS);
                    if !match_byte_ranges.is_empty() {
                        best_hit = Some(GbMultiHit {
                            distinct_terms: win_distinct,
                            win_start,
                            paragraph_text,
                            match_byte_ranges,
                        });
                    }
                }
            }

            if seen_count == term_count
                && best_hit
                    .as_ref()
                    .is_some_and(|h| h.distinct_terms == term_count)
            {
                break;
            }
        }

        if seen_count < term_count {
            return None;
        }
        let hit = best_hit?;
        let chapter_title = find_chapter_title_gb18030(raw, hit.win_start);

        Some(SearchHitSnippet {
            book_id: meta.book_id,
            relative_path: meta.relative_path.clone(),
            chapter_title,
            paragraph_text: hit.paragraph_text,
            match_byte_ranges: hit.match_byte_ranges,
        })
    }
}

#[inline]
fn find_paragraph_bounds(raw: &[u8], match_start: usize, match_end: usize) -> (usize, usize) {
    let back_floor = match_start.saturating_sub(PARAGRAPH_EXTEND_LIMIT);
    let para_start = match memrchr(b'\n', &raw[back_floor..match_start]) {
        Some(rel_nl) => back_floor + rel_nl + 1,
        None => {
            let mut s = back_floor;
            while s < match_start && (raw[s] & 0xC0) == 0x80 {
                s += 1;
            }
            s
        }
    };
    let fwd_ceil = (match_end + PARAGRAPH_EXTEND_LIMIT).min(raw.len());
    let para_end = match memchr(b'\n', &raw[match_end..fwd_ceil]) {
        Some(rel_nl) => match_end + rel_nl,
        None => {
            let mut e = fwd_ceil;
            while e > match_end && e < raw.len() && (raw[e] & 0xC0) == 0x80 {
                e -= 1;
            }
            e
        }
    };
    (para_start, para_end)
}

fn find_gb18030_safe_window(raw: &[u8], match_start: usize, match_end: usize) -> (usize, usize) {
    let search_back_start = match_start.saturating_sub(PARAGRAPH_EXTEND_LIMIT);
    let win_start = match memrchr(b'\n', &raw[search_back_start..match_start]) {
        Some(rel_nl) => search_back_start + rel_nl + 1,
        None => {
            let rough_start = match_start.saturating_sub(GB18030_WINDOW_RADIUS);
            if rough_start == 0 {
                0
            } else {
                let mut s = rough_start;
                while s < match_start && raw[s] >= 0x30 {
                    s += 1;
                }
                if s < match_start {
                    s
                } else {
                    rough_start
                }
            }
        }
    };

    let search_fwd_end = (match_end + PARAGRAPH_EXTEND_LIMIT).min(raw.len());
    let win_end = match memchr(b'\n', &raw[match_end..search_fwd_end]) {
        Some(rel_nl) => match_end + rel_nl,
        None => (match_end + GB18030_WINDOW_RADIUS).min(raw.len()),
    };

    (win_start, win_end)
}

fn extract_utf8_line_around(decoded: &str, utf8_pos: usize) -> (&str, usize) {
    let bytes = decoded.as_bytes();
    let line_start = match memrchr(b'\n', &bytes[..utf8_pos]) {
        Some(nl) => nl + 1,
        None => 0,
    };
    let line_end = match memchr(b'\n', &bytes[utf8_pos..]) {
        Some(rel_nl) => utf8_pos + rel_nl,
        None => bytes.len(),
    };
    let line = decoded[line_start..line_end].trim_end_matches('\r');
    (line, utf8_pos.saturating_sub(line_start))
}

#[inline]
fn trim_ascii_cr(slice: &[u8]) -> &[u8] {
    let mut s = slice;
    while let Some(&b'\r') = s.first() {
        s = &s[1..];
    }
    while let Some(&b'\r') = s.last() {
        s = &s[..s.len() - 1];
    }
    s
}

fn build_snippet_and_ranges(
    paragraph: &str,
    focus_byte_offset: usize,
    matchers: &QueryMatchers<'_>,
    max_chars: usize,
) -> (String, Vec<(usize, usize)>) {
    let trimmed_start = paragraph.trim_start();
    let leading_trimmed = paragraph.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end();
    let adjusted_focus = focus_byte_offset
        .saturating_sub(leading_trimmed)
        .min(trimmed.len());

    let char_indices: Vec<(usize, char)> = trimmed.char_indices().collect();
    let total_chars = char_indices.len();

    let snippet: Cow<'_, str> = if total_chars <= max_chars {
        Cow::Borrowed(trimmed)
    } else {
        let focus_char_idx = char_indices
            .partition_point(|&(byte_idx, _)| byte_idx < adjusted_focus)
            .min(total_chars.saturating_sub(1));

        let mut start_char = focus_char_idx.saturating_sub(60);
        let end_char = (start_char + max_chars).min(total_chars);
        if end_char - start_char < max_chars {
            start_char = end_char.saturating_sub(max_chars);
        }

        let start_byte = char_indices[start_char].0;
        let end_byte = if end_char < total_chars {
            char_indices[end_char].0
        } else {
            trimmed.len()
        };
        Cow::Borrowed(&trimmed[start_byte..end_byte])
    };

    let paragraph_text = snippet.into_owned();
    let match_byte_ranges = collect_match_ranges(&paragraph_text, matchers);
    (paragraph_text, match_byte_ranges)
}

fn collect_match_ranges(text: &str, matchers: &QueryMatchers<'_>) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let bytes = text.as_bytes();
    if let Some(finder) = &matchers.utf8_single {
        let needle_len = matchers.terms[0].len();
        for pos in finder.find_iter(bytes) {
            ranges.push((pos, pos + needle_len));
        }
    } else if let Some(ac) = &matchers.utf8_multi {
        for m in ac.find_overlapping_iter(bytes) {
            ranges.push((m.start(), m.end()));
        }
    }
    ranges
}

fn find_chapter_title_utf8(raw: &[u8], para_start: usize) -> Option<String> {
    if para_start == 0 {
        return None;
    }
    let window_start = para_start.saturating_sub(CHAPTER_BACKTRACK_BYTES);
    let mut slice = &raw[window_start..para_start];

    if window_start > 0 {
        if let Some(nl) = memchr(b'\n', slice) {
            slice = &slice[nl + 1..];
        } else {
            let mut idx = 0;
            while idx < slice.len() && (slice[idx] & 0xC0) == 0x80 {
                idx += 1;
            }
            slice = &slice[idx..];
        }
    }

    let text = String::from_utf8_lossy(slice);
    find_last_chapter_title_in_str(&text)
}

fn find_chapter_title_gb18030(raw: &[u8], para_start: usize) -> Option<String> {
    if para_start == 0 {
        return None;
    }
    let back_start = para_start.saturating_sub(CHAPTER_BACKTRACK_BYTES);
    let mut slice = &raw[back_start..para_start];

    if back_start > 0 {
        let nl = memchr(b'\n', slice)?;
        slice = &slice[nl + 1..];
    }

    let (decoded, _, _) = GB18030.decode(slice);
    find_last_chapter_title_in_str(&decoded)
}

fn find_last_chapter_title_in_str(text: &str) -> Option<String> {
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if is_chapter_title_line(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// 判断一行是否为常见中文小说章节标题：`第[零一二三四五六七八九十百千万0-9]+[章节回卷集]`。
pub fn is_chapter_title_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.chars().count() > 80 {
        return false;
    }

    for (byte_idx, _) in trimmed.match_indices('第') {
        let prefix = &trimmed[..byte_idx];
        let valid_prefix = if prefix.is_empty() {
            true
        } else {
            let prefix_chars = prefix.chars().count();
            prefix_chars <= 16
                && prefix.chars().last().is_some_and(|c| {
                    c.is_whitespace() || matches!(c, ']' | '】' | ')' | '）' | ':' | '：')
                })
        };
        if !valid_prefix {
            continue;
        }

        let after_di = &trimmed[byte_idx + '第'.len_utf8()..];
        let mut chars = after_di.chars();
        let mut num_count = 0usize;
        let mut unit_char = None;
        for c in &mut chars {
            if is_chapter_numeral(c) {
                num_count += 1;
            } else {
                unit_char = Some(c);
                break;
            }
        }

        if num_count > 0 && matches!(unit_char, Some('章' | '节' | '回' | '卷' | '集')) {
            return true;
        }
    }

    false
}

#[inline]
fn is_chapter_numeral(c: char) -> bool {
    c.is_ascii_digit()
        || matches!(
            c,
            '零' | '〇'
                | '一'
                | '二'
                | '两'
                | '三'
                | '四'
                | '五'
                | '六'
                | '七'
                | '八'
                | '九'
                | '十'
                | '百'
                | '千'
                | '万'
                | '亿'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chapter_title_matcher() {
        assert!(is_chapter_title_line("第一章 离开七玄门"));
        assert!(is_chapter_title_line("  第1024章 大结局  "));
        assert!(is_chapter_title_line("第十二回 决战紫禁之巅"));
        assert!(is_chapter_title_line("第三百二十五节 初入修仙界"));
        assert!(is_chapter_title_line("正文 第一卷 初露锋芒"));
        assert!(!is_chapter_title_line("他翻开第一章，仔细阅读起来。"));
        assert!(!is_chapter_title_line(""));
    }
}
