use novel_search::CandidatePassage;
use parking_lot::{Mutex, RwLock};
use roaring::RoaringBitmap;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// `bge-small-zh-v1.5` 向量维度。
pub const EMBED_DIM: usize = 512;
const B1_WORDS: usize = EMBED_DIM / 64; // 8 * u64 = 512 bits
const CACHE_MAGIC: &[u8; 4] = b"QJS1";
const CACHE_VERSION: u32 = 1;
const LOCAL_MAGIC: &[u8; 4] = b"QJL1";
const IDLE_UNLOAD_SECS: u64 = 60;
const QUERY_CACHE_CAP: usize = 16;
const BGE_ZH_QUERY_PREFIX: &str = "为这个句子生成表示以用于检索相关文章：";

/// 发现的本地可选语义资产路径（不存在时优雅降级，不报错、不阻塞）。
#[derive(Debug, Clone, Default)]
pub struct SemanticAssets {
    pub ort_dll: Option<PathBuf>,
    pub model_onnx: Option<PathBuf>,
    pub tokenizer_json: Option<PathBuf>,
    pub legacy_book_vecs: Option<PathBuf>,
    pub legacy_sample_vecs: Option<PathBuf>,
    pub legacy_sample_owner: Option<PathBuf>,
}

impl SemanticAssets {
    pub fn can_infer(&self) -> bool {
        self.ort_dll.is_some() && self.model_onnx.is_some() && self.tokenizer_json.is_some()
    }

    pub fn model_name(&self) -> String {
        self.model_onnx
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// 紧凑量化后的内存向量库：
/// - 书级向量：INT8（每书 516 字节，32,562 本仅 ~16.8 MB）
/// - 采样段向量：1-bit 二值（每段 68 字节，22 万段仅 ~15.0 MB）
/// - 本地新增书籍增量 INT8 向量（按 `stable_book_id` 索引）
#[derive(Default)]
struct QuantizedStore {
    /// 对应 `books_app.jsonl` 行号的 INT8 书级向量
    book_scales: Vec<f32>,
    book_q8: Vec<i8>,
    /// 对应 `books_app.jsonl` 行号到当前书库 `book_id` 的映射
    row_to_book_id: Vec<Option<u32>>,
    /// 采样段 1-bit 二值向量及所属 `books_app.jsonl` 行号
    sample_owners: Vec<u32>,
    sample_bits: Vec<[u64; B1_WORDS]>,
    /// 本地新增书（无 `books_app.jsonl` 行号）的 INT8 向量：`book_id -> (scale, [i8; 512])`
    local_books: HashMap<u32, (f32, Box<[i8; EMBED_DIM]>)>,
    /// 本地新增书持久化表（按 `stable_book_id` 存档）
    local_by_stable: HashMap<u32, (f32, Box<[i8; EMBED_DIM]>)>,
    disk_bytes: u64,
}

impl QuantizedStore {
    fn total_indexed_books(&self) -> usize {
        let legacy_active = self
            .row_to_book_id
            .iter()
            .enumerate()
            .filter(|&(row, bid)| {
                bid.is_some() && self.book_scales.get(row).copied().unwrap_or(0.0) > 0.0
            })
            .count();
        legacy_active + self.local_books.len()
    }

    fn total_samples(&self) -> usize {
        self.sample_owners.len()
    }

    /// 两级量化粗排：INT8 书级精算 + 1-bit 采样段 Hamming 加速（~5ms 覆盖 3.2 万书 + 22 万段）。
    fn search_candidates(
        &self,
        query_vec: &[f32; EMBED_DIM],
        allowed: &RoaringBitmap,
        top_k: usize,
    ) -> Vec<(u32, f32)> {
        if allowed.is_empty() || top_k == 0 {
            return Vec::new();
        }

        let mut best_scores: HashMap<u32, f32> = HashMap::new();

        // 1. 书级 INT8 精确内积
        let n_rows = self.book_scales.len().min(self.row_to_book_id.len());
        for row in 0..n_rows {
            let Some(book_id) = self.row_to_book_id[row] else {
                continue;
            };
            if !allowed.contains(book_id) {
                continue;
            }
            let scale = self.book_scales[row];
            if scale <= 1e-8 {
                continue;
            }
            let base = row * EMBED_DIM;
            let sim = dot_q8_f32(&self.book_q8[base..base + EMBED_DIM], scale, query_vec);
            best_scores.insert(book_id, sim);
        }

        // 2. 采样段 1-bit 二值 XNOR 加速（补充长书中局部强相关情节）
        if !self.sample_owners.is_empty() && !self.row_to_book_id.is_empty() {
            let q_bits = pack_binary_bits(query_vec);
            let mut sample_max: HashMap<u32, f32> = HashMap::new();
            for (idx, &owner_row) in self.sample_owners.iter().enumerate() {
                let Some(Some(book_id)) = self.row_to_book_id.get(owner_row as usize) else {
                    continue;
                };
                if !allowed.contains(*book_id) {
                    continue;
                }
                let bsim = binary_cosine(&q_bits, &self.sample_bits[idx]);
                sample_max
                    .entry(*book_id)
                    .and_modify(|v| {
                        if bsim > *v {
                            *v = bsim;
                        }
                    })
                    .or_insert(bsim);
            }
            for (book_id, s_sim) in sample_max {
                best_scores
                    .entry(book_id)
                    .and_modify(|b_sim| {
                        *b_sim = 0.62 * (*b_sim) + 0.38 * s_sim;
                    })
                    .or_insert(0.85 * s_sim);
            }
        }

        // 3. 本地增量书 INT8 内积
        for (&book_id, (scale, q8)) in &self.local_books {
            if !allowed.contains(book_id) || *scale <= 1e-8 {
                continue;
            }
            let sim = dot_q8_f32(q8.as_slice(), *scale, query_vec);
            best_scores
                .entry(book_id)
                .and_modify(|old| {
                    if sim > *old {
                        *old = sim;
                    }
                })
                .or_insert(sim);
        }

        let mut ranked: Vec<(u32, f32)> = best_scores
            .into_iter()
            .filter(|&(_, s)| s.is_finite() && s > 0.20)
            .collect();
        ranked.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(top_k);
        ranked
    }
}

/// 纯 Rust 中文 BERT WordPiece 分词器（读取 `tokenizer.json` 的 `model.vocab`，零额外依赖）。
pub struct WordPieceTokenizer {
    vocab: HashMap<String, i64>,
    cls_id: i64,
    sep_id: i64,
    unk_id: i64,
}

impl WordPieceTokenizer {
    pub fn from_tokenizer_json(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("读取 tokenizer.json 失败: {e}"))?;
        let val: Value =
            serde_json::from_str(&raw).map_err(|e| format!("解析 tokenizer.json 失败: {e}"))?;
        let vocab_obj = val
            .get("model")
            .and_then(|m| m.get("vocab"))
            .and_then(Value::as_object)
            .ok_or("tokenizer.json 缺少 model.vocab")?;
        let mut vocab = HashMap::with_capacity(vocab_obj.len());
        for (k, v) in vocab_obj {
            if let Some(id) = v.as_i64() {
                vocab.insert(k.clone(), id);
            }
        }
        let cls_id = vocab.get("[CLS]").copied().unwrap_or(101);
        let sep_id = vocab.get("[SEP]").copied().unwrap_or(102);
        let unk_id = vocab.get("[UNK]").copied().unwrap_or(100);
        Ok(Self {
            vocab,
            cls_id,
            sep_id,
            unk_id,
        })
    }

    /// 供单元测试使用的轻量构造器。
    #[cfg(test)]
    pub fn from_vocab(vocab: HashMap<String, i64>) -> Self {
        let cls_id = vocab.get("[CLS]").copied().unwrap_or(101);
        let sep_id = vocab.get("[SEP]").copied().unwrap_or(102);
        let unk_id = vocab.get("[UNK]").copied().unwrap_or(100);
        Self {
            vocab,
            cls_id,
            sep_id,
            unk_id,
        }
    }

    pub fn encode(&self, text: &str, max_len: usize) -> Vec<i64> {
        let limit = max_len.clamp(8, 512);
        let mut ids = Vec::with_capacity(limit.min(128));
        ids.push(self.cls_id);

        for token in basic_tokenize_bert(text) {
            if ids.len() >= limit - 1 {
                break;
            }
            if let Some(&id) = self.vocab.get(&token) {
                ids.push(id);
                continue;
            }
            // WordPiece 最长子词贪心切分
            let chars: Vec<char> = token.chars().collect();
            if chars.len() > 100 {
                ids.push(self.unk_id);
                continue;
            }
            let mut sub_ids = Vec::new();
            let mut start = 0usize;
            let mut bad = false;
            while start < chars.len() {
                let mut end = chars.len();
                let mut found: Option<i64> = None;
                while start < end {
                    let piece: String = if start > 0 {
                        let mut s = String::from("##");
                        s.extend(&chars[start..end]);
                        s
                    } else {
                        chars[start..end].iter().collect()
                    };
                    if let Some(&id) = self.vocab.get(&piece) {
                        found = Some(id);
                        break;
                    }
                    end -= 1;
                }
                if let Some(id) = found {
                    sub_ids.push(id);
                    start = end;
                } else {
                    bad = true;
                    break;
                }
            }
            if bad {
                ids.push(self.unk_id);
            } else {
                for id in sub_ids {
                    if ids.len() >= limit - 1 {
                        break;
                    }
                    ids.push(id);
                }
            }
        }

        ids.push(self.sep_id);
        ids
    }
}

fn basic_tokenize_bert(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();

    for c in text.chars() {
        if c == '\0' || c == '\u{FFFD}' || (c.is_control() && !c.is_whitespace()) {
            continue;
        }
        if c.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if is_cjk_char(c) || is_bert_punct(c) {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            tokens.push(c.to_string());
        } else {
            for lc in c.to_lowercase() {
                cur.push(lc);
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

#[inline]
fn is_cjk_char(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x20000..=0x2A6DF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
}

#[inline]
fn is_bert_punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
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
                | '「'
                | '」'
                | '『'
                | '』'
                | '～'
                | '－'
        )
}

/// 懒加载 ONNX Runtime 运行时句柄（空闲 60 秒后自动 Drop 释放 100% 模型内存）。
struct LoadedRuntime {
    ort: OrtDynamicSession,
    tokenizer: WordPieceTokenizer,
    /// Layer B 边界对话事实核验对照原型向量（吐槽/戏言 vs 真实事件陈述）
    banter_proto: [f32; EMBED_DIM],
    factual_proto: [f32; EMBED_DIM],
    last_used: Instant,
}

/// 语义引擎主句柄（线程安全，默认零模型常驻内存）。
pub struct SemanticEngine {
    assets: SemanticAssets,
    cache_path: PathBuf,
    local_cache_path: PathBuf,
    store: RwLock<QuantizedStore>,
    runtime: Mutex<Option<LoadedRuntime>>,
    query_cache: Mutex<VecDeque<(String, [f32; EMBED_DIM])>>,
    stop_reaper: Arc<AtomicBool>,
}

impl Drop for SemanticEngine {
    fn drop(&mut self) {
        self.stop_reaper.store(true, Ordering::SeqCst);
        *self.runtime.lock() = None;
    }
}

impl SemanticEngine {
    /// 启动时仅探测资产并加载紧凑量化向量（如已存在），**绝不加载 ONNX 模型**（0 MB 常驻模型内存）。
    pub fn init(library_root: &Path, index_dir: &Path) -> Arc<Self> {
        let assets = discover_semantic_assets(library_root);
        let cache_path = index_dir.join("semantic_v1.q8b1");
        let local_cache_path = index_dir.join("semantic_local.q8");

        let mut store = QuantizedStore::default();
        if cache_path.is_file()
            && let Ok(loaded) = load_quantized_cache(&cache_path)
        {
            store = loaded;
        }
        if local_cache_path.is_file()
            && let Ok((local_map, bytes)) = load_local_q8_cache(&local_cache_path)
        {
            store.local_by_stable = local_map;
            store.disk_bytes = store.disk_bytes.saturating_add(bytes);
        }

        let stop_reaper = Arc::new(AtomicBool::new(false));
        let engine = Arc::new(Self {
            assets,
            cache_path,
            local_cache_path,
            store: RwLock::new(store),
            runtime: Mutex::new(None),
            query_cache: Mutex::new(VecDeque::with_capacity(QUERY_CACHE_CAP)),
            stop_reaper: Arc::clone(&stop_reaper),
        });

        // 后台轻量化空闲回收线程：每 10 秒检查，空闲 >= 60 秒自动卸载 ONNX 模型释放内存
        let weak = Arc::downgrade(&engine);
        let _ = std::thread::Builder::new()
            .name("qingjian-semantic-reaper".into())
            .spawn(move || {
                while !stop_reaper.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(10));
                    let Some(eng) = weak.upgrade() else {
                        break;
                    };
                    let mut guard = eng.runtime.lock();
                    if let Some(rt) = guard.as_ref()
                        && rt.last_used.elapsed() >= Duration::from_secs(IDLE_UNLOAD_SECS)
                    {
                        *guard = None;
                    }
                }
            });

        engine
    }

    /// 绑定当前书库目录中每本书与 `books_app.jsonl` 行号 / `stable_book_id` 的映射。
    /// 若发现原版 `book_vecs.f32.npy` 存在而紧凑缓存尚未生成，自动在后台快速压缩生成（~1.5s，省掉 99.7% 磁盘）。
    pub fn bind_catalog(
        &self,
        row_to_book_id: Vec<Option<u32>>,
        stable_to_book_id: &HashMap<u32, u32>,
    ) {
        let need_build = !self.cache_path.is_file() && self.assets.legacy_book_vecs.is_some();
        if need_build {
            let _ = self.build_quantized_from_legacy();
        }
        let mut store_guard = self.store.write();
        let store = &mut *store_guard;
        store.row_to_book_id = row_to_book_id;
        store.local_books.clear();
        for (&stable_id, (scale, q8)) in &store.local_by_stable {
            if let Some(&book_id) = stable_to_book_id.get(&stable_id) {
                store.local_books.insert(book_id, (*scale, q8.clone()));
            }
        }
    }

    /// 从现成的 `book_vecs.f32.npy` + `sample_vecs.f32.npy` 生成超压缩 `semantic_v1.q8b1`（仅 ~31.8 MB）。
    pub fn build_quantized_from_legacy(&self) -> Result<Value, String> {
        let Some(book_npy) = &self.assets.legacy_book_vecs else {
            return Err("未发现可压缩的现成书级向量文件 book_vecs.f32.npy".into());
        };
        let (book_scales, book_q8, n_books) = quantize_npy_to_int8(book_npy)?;
        let (sample_owners, sample_bits) = match (
            &self.assets.legacy_sample_vecs,
            &self.assets.legacy_sample_owner,
        ) {
            (Some(sv), Some(so)) => quantize_samples_to_binary(sv, so).unwrap_or_default(),
            _ => (Vec::new(), Vec::new()),
        };

        let bytes = save_quantized_cache(
            &self.cache_path,
            &book_scales,
            &book_q8,
            &sample_owners,
            &sample_bits,
        )?;

        let mut store = self.store.write();
        store.book_scales = book_scales;
        store.book_q8 = book_q8;
        store.sample_owners = sample_owners;
        store.sample_bits = sample_bits;
        store.disk_bytes = bytes.saturating_add(
            fs::metadata(&self.local_cache_path)
                .map(|m| m.len())
                .unwrap_or(0),
        );

        Ok(json!({
            "ok": true,
            "books": n_books,
            "samples": store.sample_owners.len(),
            "disk_bytes": store.disk_bytes,
        }))
    }

    /// 为尚无向量的本地书籍增量计算 INT8 向量并持久化到 `semantic_local.q8`（单书仅 520 字节）。
    pub fn index_local_books(&self, items: &[(u32, u32, String)]) -> Result<usize, String> {
        if items.is_empty() || !self.assets.can_infer() {
            return Ok(0);
        }
        let missing: Vec<(u32, u32, String)> = {
            let store = self.store.read();
            items
                .iter()
                .filter(|(book_id, stable_id, _)| {
                    !store.local_by_stable.contains_key(stable_id)
                        && !store.local_books.contains_key(book_id)
                })
                .cloned()
                .collect()
        };
        if missing.is_empty() {
            return Ok(0);
        }

        let mut added = 0usize;
        for chunk in missing.chunks(16) {
            let texts: Vec<&str> = chunk.iter().map(|(_, _, t)| t.as_str()).collect();
            let vecs = self.embed_passages(&texts)?;
            let mut store = self.store.write();
            for ((book_id, stable_id, _), v) in chunk.iter().zip(vecs) {
                let (scale, q8) = quantize_vec_f32_to_i8(&v);
                store
                    .local_by_stable
                    .insert(*stable_id, (scale, Box::new(q8)));
                store.local_books.insert(*book_id, (scale, Box::new(q8)));
                added += 1;
            }
        }

        let store = self.store.read();
        let local_bytes = save_local_q8_cache(&self.local_cache_path, &store.local_by_stable)?;
        drop(store);
        let mut store_w = self.store.write();
        let main_bytes = fs::metadata(&self.cache_path).map(|m| m.len()).unwrap_or(0);
        store_w.disk_bytes = main_bytes.saturating_add(local_bytes);
        Ok(added)
    }

    pub fn needs_legacy_build(&self) -> bool {
        !self.cache_path.is_file() && self.assets.legacy_book_vecs.is_some()
    }

    pub fn is_available(&self) -> bool {
        self.assets.can_infer()
    }

    pub fn is_loaded(&self) -> bool {
        self.runtime.lock().is_some()
    }

    pub fn has_vectors(&self) -> bool {
        let s = self.store.read();
        s.total_indexed_books() > 0
    }

    /// 立即释放 ONNX Runtime 与模型内存（归零常驻占用）。
    pub fn unload(&self) -> bool {
        let mut guard = self.runtime.lock();
        guard.take().is_some()
    }

    pub fn status_json(&self) -> Value {
        let store = self.store.read();
        let loaded = self.runtime.lock().is_some();
        json!({
            "available": self.assets.can_infer(),
            "loaded": loaded,
            "indexed_books": store.total_indexed_books(),
            "indexed_samples": store.total_samples(),
            "local_embedded_books": store.local_books.len(),
            "disk_bytes": store.disk_bytes,
            "model_name": self.assets.model_name(),
            "idle_unload_secs": IDLE_UNLOAD_SECS,
        })
    }

    /// 计算查询向量（带 BGE 中文检索指令前缀与 16 条 LRU 缓存；首次调用按需加载模型）。
    pub fn embed_query(&self, query: &str) -> Result<[f32; EMBED_DIM], String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err("查询文本为空".into());
        }
        {
            let cache = self.query_cache.lock();
            if let Some((_, v)) = cache.iter().find(|(k, _)| k == trimmed) {
                return Ok(*v);
            }
        }

        let prefixed = format!("{BGE_ZH_QUERY_PREFIX}{trimmed}");
        let vec = self
            .embed_passages(&[prefixed.as_str()])?
            .into_iter()
            .next()
            .ok_or("编码查询失败")?;

        let mut cache = self.query_cache.lock();
        if cache.len() >= QUERY_CACHE_CAP {
            cache.pop_front();
        }
        cache.push_back((trimmed.to_string(), vec));
        Ok(vec)
    }

    /// 批量编码原文片段（按需加载 ONNX 会话并刷新空闲计时器）。
    pub fn embed_passages(&self, texts: &[&str]) -> Result<Vec<[f32; EMBED_DIM]>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let mut guard = self.runtime.lock();
        if guard.is_none() {
            *guard = Some(self.load_runtime()?);
        }
        let rt = guard.as_mut().unwrap();
        rt.last_used = Instant::now();
        embed_batch_with_rt(&rt.ort, &rt.tokenizer, texts)
    }

    /// 执行书级 INT8 + 采样段 1-bit 两级量化语义召回。
    pub fn recall_books(
        &self,
        query_vec: &[f32; EMBED_DIM],
        allowed: &RoaringBitmap,
        top_k: usize,
    ) -> Vec<(u32, f32)> {
        self.store
            .read()
            .search_candidates(query_vec, allowed, top_k)
    }

    /// Top-K 原文非吐槽段落精排：对候选段落批量编码并与查询向量计算余弦相似度，
    /// 同时顺带完成 Layer B 边界对话反讽/吐槽语义复核。
    pub fn rerank_and_verify_passages(
        &self,
        query_vec: &[f32; EMBED_DIM],
        passages: &[CandidatePassage],
        filter_banter: bool,
    ) -> Result<Vec<(usize, f32, bool)>, String> {
        if passages.is_empty() {
            return Ok(Vec::new());
        }
        let mut guard = self.runtime.lock();
        if guard.is_none() {
            *guard = Some(self.load_runtime()?);
        }
        let rt = guard.as_mut().unwrap();
        rt.last_used = Instant::now();

        let texts: Vec<&str> = passages.iter().map(|p| p.text.as_str()).collect();
        let vecs = embed_batch_with_rt(&rt.ort, &rt.tokenizer, &texts)?;

        let mut scored: Vec<(usize, f32, bool)> = Vec::with_capacity(passages.len());
        for (idx, (p, pv)) in passages.iter().zip(vecs.iter()).enumerate() {
            let mut sim = dot_f32(query_vec, pv);
            let mut flagged_banter = false;

            // Layer B 边界对话/心理语义核验：仅对非纯叙事边界段运行吐槽对照原型检查
            if filter_banter && p.reality_score < 0.85 {
                let f_sim = dot_f32(&rt.factual_proto, pv);
                let b_sim = dot_f32(&rt.banter_proto, pv);
                if b_sim - f_sim > 0.055 {
                    flagged_banter = true;
                    sim *= 0.25;
                }
            }
            scored.push((idx, sim, flagged_banter));
        }
        scored.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        Ok(scored)
    }

    /// 针对关键词检索中处于边界分数（实情对话/心理）的 Top-K 片段，仅在模型已加载时做一次零额外加载的快速复核。
    pub fn check_borderline_if_loaded(&self, passage: &str) -> Option<bool> {
        let mut guard = self.runtime.lock();
        let rt = guard.as_mut()?;
        rt.last_used = Instant::now();
        let vec = embed_batch_with_rt(&rt.ort, &rt.tokenizer, &[passage])
            .ok()?
            .into_iter()
            .next()?;
        let f_sim = dot_f32(&rt.factual_proto, &vec);
        let b_sim = dot_f32(&rt.banter_proto, &vec);
        Some(b_sim - f_sim > 0.06)
    }

    fn load_runtime(&self) -> Result<LoadedRuntime, String> {
        let dll = self
            .assets
            .ort_dll
            .as_ref()
            .ok_or("未找到 onnxruntime.dll，语义插件未就绪")?;
        let model = self
            .assets
            .model_onnx
            .as_ref()
            .ok_or("未找到语义 ONNX 模型文件")?;
        let tok_path = self
            .assets
            .tokenizer_json
            .as_ref()
            .ok_or("未找到 tokenizer.json")?;

        let tokenizer = WordPieceTokenizer::from_tokenizer_json(tok_path)?;
        let ort = OrtDynamicSession::open(dll, model)?;

        // 预计算 Layer B 边界对话事实核验对照原型（耗时 ~25ms）
        let banter_seeds = [
            "角色在开玩笑吐槽反讽玩梗，事情并没有真的发生",
            "这只是人物嘴上调侃、比喻、做梦或随口假设的戏言",
            "主角吐槽小说里的常见套路桥段，并非当前真实剧情",
        ];
        let factual_seeds = [
            "客观叙述已经真实发生的人物行动、冲突与剧情事件",
            "角色郑重承认、证实或陈述已经发生的真实经过",
            "故事中实际发生了背叛、战斗、救援或身份变化等具体情节",
        ];
        let banter_vecs = embed_batch_with_rt(&ort, &tokenizer, &banter_seeds)?;
        let factual_vecs = embed_batch_with_rt(&ort, &tokenizer, &factual_seeds)?;

        Ok(LoadedRuntime {
            ort,
            tokenizer,
            banter_proto: mean_l2_normalize(&banter_vecs),
            factual_proto: mean_l2_normalize(&factual_vecs),
            last_used: Instant::now(),
        })
    }
}

fn embed_batch_with_rt(
    ort: &OrtDynamicSession,
    tokenizer: &WordPieceTokenizer,
    texts: &[&str],
) -> Result<Vec<[f32; EMBED_DIM]>, String> {
    let batch = texts.len();
    if batch == 0 {
        return Ok(Vec::new());
    }
    let encoded: Vec<Vec<i64>> = texts.iter().map(|t| tokenizer.encode(t, 256)).collect();
    let max_seq = encoded.iter().map(Vec::len).max().unwrap_or(2).max(2);

    let mut input_ids = vec![0i64; batch * max_seq];
    let mut attention_mask = vec![0i64; batch * max_seq];
    let token_type_ids = vec![0i64; batch * max_seq];

    for (b, seq) in encoded.iter().enumerate() {
        let off = b * max_seq;
        for (i, &id) in seq.iter().enumerate() {
            input_ids[off + i] = id;
            attention_mask[off + i] = 1;
        }
    }

    let raw_out = ort.run_cls_pool(batch, max_seq, &input_ids, &attention_mask, &token_type_ids)?;
    let mut out = Vec::with_capacity(batch);
    for mut v in raw_out {
        l2_normalize_in_place(&mut v);
        out.push(v);
    }
    Ok(out)
}

// ============================================================================
// 向量量化与二进制紧凑序列化（INT8 书级 + 1-bit 采样段）
// ============================================================================

pub fn quantize_vec_f32_to_i8(v: &[f32]) -> (f32, [i8; EMBED_DIM]) {
    let mut max_abs = 0.0f32;
    for &x in v.iter().take(EMBED_DIM) {
        let a = x.abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    let mut q8 = [0i8; EMBED_DIM];
    if max_abs <= 1e-8 {
        return (0.0, q8);
    }
    let inv = 127.0 / max_abs;
    for (dst, &x) in q8.iter_mut().zip(v.iter()) {
        *dst = (x * inv).round().clamp(-127.0, 127.0) as i8;
    }
    (max_abs, q8)
}

pub fn dot_q8_f32(q8: &[i8], scale: f32, q: &[f32; EMBED_DIM]) -> f32 {
    let mut acc = 0.0f32;
    for i in 0..EMBED_DIM {
        acc += (q8[i] as f32) * q[i];
    }
    acc * (scale / 127.0)
}

pub fn pack_binary_bits(v: &[f32]) -> [u64; B1_WORDS] {
    let mut words = [0u64; B1_WORDS];
    for (i, &x) in v.iter().take(EMBED_DIM).enumerate() {
        if x >= 0.0 {
            words[i >> 6] |= 1u64 << (i & 63);
        }
    }
    words
}

#[inline]
pub fn binary_cosine(a: &[u64; B1_WORDS], b: &[u64; B1_WORDS]) -> f32 {
    let mut diff = 0u32;
    for k in 0..B1_WORDS {
        diff += (a[k] ^ b[k]).count_ones();
    }
    let matched = EMBED_DIM as i32 - diff as i32;
    ((2 * matched - EMBED_DIM as i32) as f32) / (EMBED_DIM as f32)
}

#[inline]
fn dot_f32(a: &[f32; EMBED_DIM], b: &[f32; EMBED_DIM]) -> f32 {
    let mut s = 0.0f32;
    for i in 0..EMBED_DIM {
        s += a[i] * b[i];
    }
    s
}

fn l2_normalize_in_place(v: &mut [f32; EMBED_DIM]) {
    let norm = dot_f32(v, v).sqrt();
    if norm > 1e-8 {
        let inv = 1.0 / norm;
        for x in v.iter_mut() {
            *x *= inv;
        }
    }
}

fn mean_l2_normalize(vecs: &[[f32; EMBED_DIM]]) -> [f32; EMBED_DIM] {
    let mut avg = [0.0f32; EMBED_DIM];
    if vecs.is_empty() {
        return avg;
    }
    for v in vecs {
        for i in 0..EMBED_DIM {
            avg[i] += v[i];
        }
    }
    l2_normalize_in_place(&mut avg);
    avg
}

/// 解析 NumPy `.npy` 文件头，返回 `(header_len, shape, descr)`。
fn parse_npy_header(reader: &mut BufReader<File>) -> Result<(Vec<usize>, String), String> {
    let mut magic = [0u8; 6];
    reader
        .read_exact(&mut magic)
        .map_err(|e| format!("读取 npy 头失败: {e}"))?;
    if &magic != b"\x93NUMPY" {
        return Err("无效的 .npy 文件头".into());
    }
    let mut ver = [0u8; 2];
    reader.read_exact(&mut ver).map_err(|e| e.to_string())?;
    let hdr_len = if ver[0] == 1 {
        let mut b = [0u8; 2];
        reader.read_exact(&mut b).map_err(|e| e.to_string())?;
        u16::from_le_bytes(b) as usize
    } else {
        let mut b = [0u8; 4];
        reader.read_exact(&mut b).map_err(|e| e.to_string())?;
        u32::from_le_bytes(b) as usize
    };
    let mut hdr_bytes = vec![0u8; hdr_len];
    reader
        .read_exact(&mut hdr_bytes)
        .map_err(|e| e.to_string())?;
    let hdr = String::from_utf8_lossy(&hdr_bytes);

    let descr = extract_py_dict_str(&hdr, "'descr'").ok_or("npy 缺少 descr")?;
    let shape_raw = extract_py_tuple(&hdr, "'shape'").ok_or("npy 缺少 shape")?;
    let shape: Vec<usize> = shape_raw
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect();
    Ok((shape, descr))
}

fn extract_py_dict_str(s: &str, key: &str) -> Option<String> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let quote = after.chars().next()?;
    let inner = &after[quote.len_utf8()..];
    let end = inner.find(quote)?;
    Some(inner[..end].to_string())
}

fn extract_py_tuple(s: &str, key: &str) -> Option<String> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    let open = rest.find('(')?;
    let close = rest[open + 1..].find(')')?;
    Some(rest[open + 1..open + 1 + close].to_string())
}

fn quantize_npy_to_int8(path: &Path) -> Result<(Vec<f32>, Vec<i8>, usize), String> {
    let file = File::open(path).map_err(|e| format!("打开 book_vecs 失败: {e}"))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let (shape, descr) = parse_npy_header(&mut reader)?;
    if shape.len() != 2 || shape[1] != EMBED_DIM || !descr.contains("f4") {
        return Err(format!(
            "不支持的 book_vecs 格式: shape={shape:?}, descr={descr}"
        ));
    }
    let n_books = shape[0];
    let mut scales = Vec::with_capacity(n_books);
    let mut q8_all = Vec::with_capacity(n_books * EMBED_DIM);
    let mut row_bytes = vec![0u8; EMBED_DIM * 4];
    let mut row_f32 = [0.0f32; EMBED_DIM];

    for _ in 0..n_books {
        reader
            .read_exact(&mut row_bytes)
            .map_err(|e| format!("读取 book_vecs 行失败: {e}"))?;
        for i in 0..EMBED_DIM {
            let b = &row_bytes[i * 4..i * 4 + 4];
            row_f32[i] = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        let (scale, q8) = quantize_vec_f32_to_i8(&row_f32);
        scales.push(scale);
        q8_all.extend_from_slice(&q8);
    }
    Ok((scales, q8_all, n_books))
}

fn quantize_samples_to_binary(
    vecs_path: &Path,
    owner_path: &Path,
) -> Result<(Vec<u32>, Vec<[u64; B1_WORDS]>), String> {
    // 1. 读取 sample_owner.npy (int32)
    let mut o_reader = BufReader::with_capacity(
        128 * 1024,
        File::open(owner_path).map_err(|e| e.to_string())?,
    );
    let (o_shape, o_descr) = parse_npy_header(&mut o_reader)?;
    if o_shape.len() != 1 || !o_descr.contains("i4") {
        return Err(format!("不支持的 sample_owner 格式: {o_shape:?} {o_descr}"));
    }
    let n_samples = o_shape[0];
    let mut owners = Vec::with_capacity(n_samples);
    let mut buf4 = [0u8; 4];
    for _ in 0..n_samples {
        o_reader.read_exact(&mut buf4).map_err(|e| e.to_string())?;
        owners.push(i32::from_le_bytes(buf4).max(0) as u32);
    }

    // 2. 流式量化 sample_vecs.f32.npy -> 1-bit Binary（峰值内存 < 20 MB！）
    let mut v_reader = BufReader::with_capacity(
        512 * 1024,
        File::open(vecs_path).map_err(|e| e.to_string())?,
    );
    let (v_shape, v_descr) = parse_npy_header(&mut v_reader)?;
    if v_shape.len() != 2
        || v_shape[0] != n_samples
        || v_shape[1] != EMBED_DIM
        || !v_descr.contains("f4")
    {
        return Err(format!("不支持的 sample_vecs 格式: {v_shape:?} {v_descr}"));
    }
    let mut bits_all = Vec::with_capacity(n_samples);
    let mut row_bytes = vec![0u8; EMBED_DIM * 4];
    let mut row_f32 = [0.0f32; EMBED_DIM];
    for _ in 0..n_samples {
        v_reader
            .read_exact(&mut row_bytes)
            .map_err(|e| e.to_string())?;
        for i in 0..EMBED_DIM {
            let b = &row_bytes[i * 4..i * 4 + 4];
            row_f32[i] = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        bits_all.push(pack_binary_bits(&row_f32));
    }

    Ok((owners, bits_all))
}

fn save_quantized_cache(
    path: &Path,
    scales: &[f32],
    q8: &[i8],
    owners: &[u32],
    bits: &[[u64; B1_WORDS]],
) -> Result<u64, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("q8b1.tmp.{}", std::process::id()));
    {
        let file = File::create(&tmp).map_err(|e| e.to_string())?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        w.write_all(CACHE_MAGIC).map_err(|e| e.to_string())?;
        w.write_all(&CACHE_VERSION.to_le_bytes())
            .map_err(|e| e.to_string())?;
        w.write_all(&(EMBED_DIM as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        w.write_all(&(scales.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        w.write_all(&(owners.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        w.write_all(&0u32.to_le_bytes())
            .map_err(|e| e.to_string())?;

        for (i, &sc) in scales.iter().enumerate() {
            w.write_all(&sc.to_le_bytes()).map_err(|e| e.to_string())?;
            let slice = &q8[i * EMBED_DIM..(i + 1) * EMBED_DIM];
            let u8_slice: &[u8] =
                unsafe { std::slice::from_raw_parts(slice.as_ptr() as *const u8, EMBED_DIM) };
            w.write_all(u8_slice).map_err(|e| e.to_string())?;
        }
        for (&own, words) in owners.iter().zip(bits.iter()) {
            w.write_all(&own.to_le_bytes()).map_err(|e| e.to_string())?;
            for &word in words {
                w.write_all(&word.to_le_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

fn load_quantized_cache(path: &Path) -> Result<QuantizedStore, String> {
    let disk_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut r = BufReader::with_capacity(256 * 1024, File::open(path).map_err(|e| e.to_string())?);
    let mut hdr = [0u8; 24];
    r.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    if &hdr[0..4] != CACHE_MAGIC {
        return Err("无效的量化向量缓存头".into());
    }
    let ver = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let dim = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    let n_books = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
    let n_samples = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]) as usize;
    if ver != CACHE_VERSION || dim != EMBED_DIM {
        return Err("量化向量缓存版本或维度不匹配".into());
    }

    let expected_size = 24u64
        + (n_books as u64) * (4 + EMBED_DIM as u64)
        + (n_samples as u64) * (4 + (B1_WORDS * 8) as u64);
    if disk_bytes < expected_size {
        return Err("量化向量缓存文件不完整".into());
    }

    let mut scales = Vec::with_capacity(n_books);
    let mut q8_all = vec![0i8; n_books * EMBED_DIM];
    let mut sc_buf = [0u8; 4];
    for i in 0..n_books {
        r.read_exact(&mut sc_buf).map_err(|e| e.to_string())?;
        scales.push(f32::from_le_bytes(sc_buf));
        let dst = &mut q8_all[i * EMBED_DIM..(i + 1) * EMBED_DIM];
        let dst_u8: &mut [u8] =
            unsafe { std::slice::from_raw_parts_mut(dst.as_mut_ptr() as *mut u8, EMBED_DIM) };
        r.read_exact(dst_u8).map_err(|e| e.to_string())?;
    }

    let mut owners = Vec::with_capacity(n_samples);
    let mut bits = Vec::with_capacity(n_samples);
    let mut own_buf = [0u8; 4];
    let mut word_buf = [0u8; 8];
    for _ in 0..n_samples {
        r.read_exact(&mut own_buf).map_err(|e| e.to_string())?;
        owners.push(u32::from_le_bytes(own_buf));
        let mut words = [0u64; B1_WORDS];
        for w in &mut words {
            r.read_exact(&mut word_buf).map_err(|e| e.to_string())?;
            *w = u64::from_le_bytes(word_buf);
        }
        bits.push(words);
    }

    Ok(QuantizedStore {
        book_scales: scales,
        book_q8: q8_all,
        row_to_book_id: Vec::new(),
        sample_owners: owners,
        sample_bits: bits,
        local_books: HashMap::new(),
        local_by_stable: HashMap::new(),
        disk_bytes,
    })
}

fn save_local_q8_cache(
    path: &Path,
    map: &HashMap<u32, (f32, Box<[i8; EMBED_DIM]>)>,
) -> Result<u64, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("q8.tmp.{}", std::process::id()));
    {
        let mut w = BufWriter::new(File::create(&tmp).map_err(|e| e.to_string())?);
        w.write_all(LOCAL_MAGIC).map_err(|e| e.to_string())?;
        w.write_all(&(map.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        for (&stable_id, (scale, q8)) in map {
            w.write_all(&stable_id.to_le_bytes())
                .map_err(|e| e.to_string())?;
            w.write_all(&scale.to_le_bytes())
                .map_err(|e| e.to_string())?;
            let u8_slice: &[u8] =
                unsafe { std::slice::from_raw_parts(q8.as_ptr() as *const u8, EMBED_DIM) };
            w.write_all(u8_slice).map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

#[allow(clippy::type_complexity)]
fn load_local_q8_cache(
    path: &Path,
) -> Result<(HashMap<u32, (f32, Box<[i8; EMBED_DIM]>)>, u64), String> {
    let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut r = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
    let mut hdr = [0u8; 8];
    r.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    if &hdr[0..4] != LOCAL_MAGIC {
        return Err("无效的本地向量缓存头".into());
    }
    let count = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    let mut map = HashMap::with_capacity(count);
    let mut b4 = [0u8; 4];
    for _ in 0..count {
        r.read_exact(&mut b4).map_err(|e| e.to_string())?;
        let stable_id = u32::from_le_bytes(b4);
        r.read_exact(&mut b4).map_err(|e| e.to_string())?;
        let scale = f32::from_le_bytes(b4);
        let mut q8 = Box::new([0i8; EMBED_DIM]);
        let dst_u8: &mut [u8] =
            unsafe { std::slice::from_raw_parts_mut(q8.as_mut_ptr() as *mut u8, EMBED_DIM) };
        r.read_exact(dst_u8).map_err(|e| e.to_string())?;
        map.insert(stable_id, (scale, q8));
    }
    Ok((map, bytes))
}

// ============================================================================
// 本地资产自动发现（优先 INT8 模型，优雅回退至现有 model_optimized.onnx）
// ============================================================================

fn discover_semantic_assets(library_root: &Path) -> SemanticAssets {
    let mut bases = vec![library_root.to_path_buf()];
    if let Some(parent) = library_root.parent() {
        bases.push(parent.to_path_buf());
        if let Some(gp) = parent.parent() {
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

    let mut expanded_roots = Vec::new();
    for b in &bases {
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
            if !expanded_roots.contains(&sub) {
                expanded_roots.push(sub);
            }
        }
    }

    let ort_dll = expanded_roots
        .iter()
        .flat_map(|r| {
            [
                r.join("onnxruntime.dll"),
                r.join("semantic").join("onnxruntime.dll"),
                r.join("_internal")
                    .join("onnxruntime")
                    .join("capi")
                    .join("onnxruntime.dll"),
            ]
        })
        .find(|p| p.is_file());

    let mut model_onnx: Option<PathBuf> = None;
    let mut tokenizer_json: Option<PathBuf> = None;
    for r in &expanded_roots {
        if let Some((m, t)) = find_bge_model_in(r) {
            model_onnx = Some(m);
            tokenizer_json = Some(t);
            break;
        }
    }

    let legacy_book_vecs = expanded_roots
        .iter()
        .map(|r| r.join("data").join("cache").join("book_vecs.f32.npy"))
        .find(|p| p.is_file());
    let legacy_sample_vecs = expanded_roots
        .iter()
        .map(|r| r.join("data").join("cache").join("sample_vecs.f32.npy"))
        .find(|p| p.is_file());
    let legacy_sample_owner = expanded_roots
        .iter()
        .map(|r| r.join("data").join("cache").join("sample_owner.npy"))
        .find(|p| p.is_file());

    SemanticAssets {
        ort_dll,
        model_onnx,
        tokenizer_json,
        legacy_book_vecs,
        legacy_sample_vecs,
        legacy_sample_owner,
    }
}

fn find_bge_model_in(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let direct_dirs = [
        root.join("semantic"),
        root.join("models").join("bge-small-zh-v1.5"),
        root.join("models").join("int8"),
    ];
    for dir in &direct_dirs {
        if let Some(pair) = pick_model_and_tok(dir) {
            return Some(pair);
        }
    }
    let snapshots = root
        .join("models")
        .join("models--Qdrant--bge-small-zh-v1.5")
        .join("snapshots");
    if let Ok(entries) = fs::read_dir(&snapshots) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir()
                && let Some(pair) = pick_model_and_tok(&p)
            {
                return Some(pair);
            }
        }
    }
    None
}

fn pick_model_and_tok(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let tok = dir.join("tokenizer.json");
    if !tok.is_file() {
        return None;
    }
    for name in [
        "model_int8.onnx",
        "model_quantized.onnx",
        "model_optimized.onnx",
        "model.onnx",
    ] {
        let m = dir.join(name);
        if m.is_file() {
            return Some((m, tok));
        }
    }
    None
}

// ============================================================================
// 零第三方依赖 Windows ONNX Runtime 动态 C-API 封装（兼容 ORT 1.17 ~ 1.32+）
// ============================================================================

#[cfg(windows)]
mod ort_ffi {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW, LoadLibraryW,
    };

    #[repr(C)]
    struct OrtApiBase {
        get_api: unsafe extern "system" fn(u32) -> *const *const c_void,
        _get_version_string: unsafe extern "system" fn() -> *const c_char,
    }

    type FnOrtGetApiBase = unsafe extern "system" fn() -> *const OrtApiBase;
    type FnGetErrorMessage = unsafe extern "system" fn(*const c_void) -> *const c_char;
    type FnCreateEnv =
        unsafe extern "system" fn(c_int, *const c_char, *mut *mut c_void) -> *mut c_void;
    type FnCreateSession = unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *mut c_void,
        *mut *mut c_void,
    ) -> *mut c_void;
    type FnRun = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const *const c_char,
        *const *const c_void,
        usize,
        *const *const c_char,
        usize,
        *mut *mut c_void,
    ) -> *mut c_void;
    type FnCreateSessionOptions = unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void;
    type FnSetIntraOpNumThreads = unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void;
    type FnCreateTensorWithData = unsafe extern "system" fn(
        *const c_void,
        *mut c_void,
        usize,
        *const i64,
        usize,
        c_int,
        *mut *mut c_void,
    ) -> *mut c_void;
    type FnGetTensorMutableData =
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> *mut c_void;
    type FnCreateCpuMemoryInfo =
        unsafe extern "system" fn(c_int, c_int, *mut *mut c_void) -> *mut c_void;
    type FnRelease = unsafe extern "system" fn(*mut c_void);

    pub struct OrtDynamicSession {
        module: HMODULE,
        table: *const *const c_void,
        env: *mut c_void,
        opts: *mut c_void,
        session: *mut c_void,
        mem_info: *mut c_void,
    }

    // 所有访问均由上层 `SemanticEngine::runtime: Mutex<...>` 串行保护
    unsafe impl Send for OrtDynamicSession {}

    impl OrtDynamicSession {
        pub fn open(dll_path: &Path, model_path: &Path) -> Result<Self, String> {
            let dll_wide: Vec<u16> = dll_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let module = unsafe {
                let m = LoadLibraryExW(
                    dll_wide.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_WITH_ALTERED_SEARCH_PATH,
                );
                if m.is_null() {
                    LoadLibraryW(dll_wide.as_ptr())
                } else {
                    m
                }
            };
            if module.is_null() {
                return Err(format!("无法加载 onnxruntime.dll: {}", dll_path.display()));
            }

            let sym = CString::new("OrtGetApiBase").unwrap();
            let proc = unsafe { GetProcAddress(module, sym.as_ptr() as *const u8) };
            let Some(proc_fn) = proc else {
                unsafe { FreeLibrary(module) };
                return Err("onnxruntime.dll 缺少 OrtGetApiBase 导出".into());
            };
            let get_base: FnOrtGetApiBase = unsafe { std::mem::transmute(proc_fn) };
            let api_base = unsafe { get_base() };
            if api_base.is_null() {
                unsafe { FreeLibrary(module) };
                return Err("OrtGetApiBase 返回空指针".into());
            }
            let table = unsafe { ((*api_base).get_api)(17) };
            if table.is_null() {
                unsafe { FreeLibrary(module) };
                return Err("当前 onnxruntime.dll 不支持 ORT C-API v17".into());
            }

            let mut obj = Self {
                module,
                table,
                env: std::ptr::null_mut(),
                opts: std::ptr::null_mut(),
                session: std::ptr::null_mut(),
                mem_info: std::ptr::null_mut(),
            };

            let log_id = CString::new("qingjian-semantic").unwrap();
            let create_env: FnCreateEnv = unsafe { obj.slot(3) };
            let st = unsafe { create_env(3, log_id.as_ptr(), &mut obj.env) };
            obj.check(st)?;

            let create_opts: FnCreateSessionOptions = unsafe { obj.slot(10) };
            let st = unsafe { create_opts(&mut obj.opts) };
            obj.check(st)?;

            let set_threads: FnSetIntraOpNumThreads = unsafe { obj.slot(24) };
            let threads = std::thread::available_parallelism()
                .map(|n| n.get().clamp(1, 4) as c_int)
                .unwrap_or(2);
            let st = unsafe { set_threads(obj.opts, threads) };
            obj.check(st)?;

            let model_wide: Vec<u16> = model_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let create_sess: FnCreateSession = unsafe { obj.slot(7) };
            let st =
                unsafe { create_sess(obj.env, model_wide.as_ptr(), obj.opts, &mut obj.session) };
            obj.check(st)?;

            let create_mem: FnCreateCpuMemoryInfo = unsafe { obj.slot(69) };
            // OrtArenaAllocator = 1, OrtMemTypeDefault = 0
            let st = unsafe { create_mem(1, 0, &mut obj.mem_info) };
            obj.check(st)?;

            Ok(obj)
        }

        pub fn run_cls_pool(
            &self,
            batch: usize,
            seq_len: usize,
            input_ids: &[i64],
            attention_mask: &[i64],
            token_type_ids: &[i64],
        ) -> Result<Vec<[f32; EMBED_DIM]>, String> {
            let create_tensor: FnCreateTensorWithData = unsafe { self.slot(49) };
            let run_fn: FnRun = unsafe { self.slot(9) };
            let get_data: FnGetTensorMutableData = unsafe { self.slot(51) };
            let release_val: FnRelease = unsafe { self.slot(96) };

            let shape = [batch as i64, seq_len as i64];
            let byte_len = batch * seq_len * std::mem::size_of::<i64>();
            // ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64 = 7
            let mut t_ids = std::ptr::null_mut();
            let mut t_mask = std::ptr::null_mut();
            let mut t_type = std::ptr::null_mut();

            let res = (|| -> Result<Vec<[f32; EMBED_DIM]>, String> {
                self.check(unsafe {
                    create_tensor(
                        self.mem_info,
                        input_ids.as_ptr() as *mut c_void,
                        byte_len,
                        shape.as_ptr(),
                        shape.len(),
                        7,
                        &mut t_ids,
                    )
                })?;
                self.check(unsafe {
                    create_tensor(
                        self.mem_info,
                        attention_mask.as_ptr() as *mut c_void,
                        byte_len,
                        shape.as_ptr(),
                        shape.len(),
                        7,
                        &mut t_mask,
                    )
                })?;
                self.check(unsafe {
                    create_tensor(
                        self.mem_info,
                        token_type_ids.as_ptr() as *mut c_void,
                        byte_len,
                        shape.as_ptr(),
                        shape.len(),
                        7,
                        &mut t_type,
                    )
                })?;

                let n_ids = CString::new("input_ids").unwrap();
                let n_mask = CString::new("attention_mask").unwrap();
                let n_type = CString::new("token_type_ids").unwrap();
                let n_out = CString::new("last_hidden_state").unwrap();

                let in_names = [n_ids.as_ptr(), n_mask.as_ptr(), n_type.as_ptr()];
                let in_vals = [
                    t_ids as *const c_void,
                    t_mask as *const c_void,
                    t_type as *const c_void,
                ];
                let out_names = [n_out.as_ptr()];
                let mut out_vals = [std::ptr::null_mut::<c_void>()];

                self.check(unsafe {
                    run_fn(
                        self.session,
                        std::ptr::null(),
                        in_names.as_ptr(),
                        in_vals.as_ptr(),
                        in_vals.len(),
                        out_names.as_ptr(),
                        out_names.len(),
                        out_vals.as_mut_ptr(),
                    )
                })?;

                let out_val = out_vals[0];
                let mut raw_ptr = std::ptr::null_mut();
                let data_res = self.check(unsafe { get_data(out_val, &mut raw_ptr) });
                let mut results = Vec::with_capacity(batch);
                if data_res.is_ok() && !raw_ptr.is_null() {
                    let floats = unsafe {
                        std::slice::from_raw_parts(
                            raw_ptr as *const f32,
                            batch * seq_len * EMBED_DIM,
                        )
                    };
                    for b in 0..batch {
                        let cls_offset = b * seq_len * EMBED_DIM;
                        let mut vec = [0.0f32; EMBED_DIM];
                        vec.copy_from_slice(&floats[cls_offset..cls_offset + EMBED_DIM]);
                        results.push(vec);
                    }
                }
                if !out_val.is_null() {
                    unsafe { release_val(out_val) };
                }
                data_res?;
                Ok(results)
            })();

            if !t_ids.is_null() {
                unsafe { release_val(t_ids) };
            }
            if !t_mask.is_null() {
                unsafe { release_val(t_mask) };
            }
            if !t_type.is_null() {
                unsafe { release_val(t_type) };
            }
            res
        }

        unsafe fn slot<T: Copy>(&self, idx: usize) -> T {
            let ptr = unsafe { *self.table.add(idx) };
            unsafe { std::mem::transmute_copy(&ptr) }
        }

        fn check(&self, status: *mut c_void) -> Result<(), String> {
            if status.is_null() {
                return Ok(());
            }
            let get_msg: FnGetErrorMessage = unsafe { self.slot(2) };
            let release_status: FnRelease = unsafe { self.slot(93) };
            let msg = unsafe {
                let c_ptr = get_msg(status);
                let text = if c_ptr.is_null() {
                    "ONNX Runtime 未知错误".to_string()
                } else {
                    CStr::from_ptr(c_ptr).to_string_lossy().into_owned()
                };
                release_status(status);
                text
            };
            Err(format!("ONNX 推理失败: {msg}"))
        }
    }

    impl Drop for OrtDynamicSession {
        fn drop(&mut self) {
            unsafe {
                let rel_mem: FnRelease = self.slot(94);
                let rel_sess: FnRelease = self.slot(95);
                let rel_opts: FnRelease = self.slot(100);
                let rel_env: FnRelease = self.slot(92);
                if !self.mem_info.is_null() {
                    rel_mem(self.mem_info);
                }
                if !self.session.is_null() {
                    rel_sess(self.session);
                }
                if !self.opts.is_null() {
                    rel_opts(self.opts);
                }
                if !self.env.is_null() {
                    rel_env(self.env);
                }
                if !self.module.is_null() {
                    FreeLibrary(self.module);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod ort_ffi {
    use super::*;
    pub struct OrtDynamicSession;
    impl OrtDynamicSession {
        pub fn open(_dll: &Path, _model: &Path) -> Result<Self, String> {
            Err("当前平台暂未启用 ONNX 动态加载".into())
        }
        pub fn run_cls_pool(
            &self,
            _batch: usize,
            _seq_len: usize,
            _input_ids: &[i64],
            _attention_mask: &[i64],
            _token_type_ids: &[i64],
        ) -> Result<Vec<[f32; EMBED_DIM]>, String> {
            Err("当前平台暂未启用 ONNX 推理".into())
        }
    }
}

use ort_ffi::OrtDynamicSession;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wordpiece_tokenizer_splits_cjk_punct_and_english_subwords() {
        let mut vocab = HashMap::new();
        vocab.insert("[CLS]".into(), 101);
        vocab.insert("[SEP]".into(), 102);
        vocab.insert("[UNK]".into(), 100);
        vocab.insert("主".into(), 10);
        vocab.insert("角".into(), 11);
        vocab.insert("，".into(), 12);
        vocab.insert("play".into(), 20);
        vocab.insert("##ing".into(), 21);
        let tok = WordPieceTokenizer::from_vocab(vocab);
        let ids = tok.encode("主角，Playing", 32);
        assert_eq!(ids, vec![101, 10, 11, 12, 20, 21, 102]);
    }

    #[test]
    fn int8_and_binary_quantization_preserve_similarity_ranking() {
        let mut target = [0.0f32; EMBED_DIM];
        let mut other = [0.0f32; EMBED_DIM];
        for i in 0..EMBED_DIM {
            target[i] = if i % 2 == 0 { 1.0 } else { -0.5 };
            other[i] = if i % 3 == 0 { -1.0 } else { 0.4 };
        }
        l2_normalize_in_place(&mut target);
        l2_normalize_in_place(&mut other);

        let (sc_t, q8_t) = quantize_vec_f32_to_i8(&target);
        let (sc_o, q8_o) = quantize_vec_f32_to_i8(&other);
        let sim_t = dot_q8_f32(&q8_t, sc_t, &target);
        let sim_o = dot_q8_f32(&q8_o, sc_o, &target);
        assert!((sim_t - 1.0).abs() < 0.01, "self sim={sim_t}");
        assert!(sim_t > sim_o + 0.5);

        let b_t = pack_binary_bits(&target);
        let b_o = pack_binary_bits(&other);
        assert!((binary_cosine(&b_t, &b_t) - 1.0).abs() < 1e-6);
        assert!(binary_cosine(&b_t, &b_t) > binary_cosine(&b_t, &b_o) + 0.3);
    }

    #[test]
    fn quantized_cache_roundtrips_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("semantic_v1.q8b1");
        let mut v0 = [0.0f32; EMBED_DIM];
        v0[0] = 0.8;
        v0[1] = -0.6;
        let (sc0, q80) = quantize_vec_f32_to_i8(&v0);
        let b0 = pack_binary_bits(&v0);
        let written = save_quantized_cache(&path, &[sc0], &q80, &[0u32], &[b0]).unwrap();
        assert!(written > 24);
        let loaded = load_quantized_cache(&path).unwrap();
        assert_eq!(loaded.book_scales.len(), 1);
        assert_eq!(loaded.sample_owners, vec![0]);
        assert!((dot_q8_f32(&loaded.book_q8, loaded.book_scales[0], &v0) - 1.0).abs() < 0.01);
    }
}
