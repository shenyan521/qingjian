use crate::metadata::{
    BookRichMeta, MetadataLookup, extract_intro_match_excerpt, intro_matches_term,
    meta_matches_exclusion, risk_group_keywords, topic_preset_keywords,
};
use crate::nlp;
use crate::semantic::SemanticEngine;
use novel_search::{
    BanterFilterMode, BookMeta, DEFAULT_SCENE_WINDOW_CHARS, ExclusionStrictness, NovelSearchEngine,
    ParsedBook, ProximityMode, SearchOptions, SyncReport, clean_book_stem, extract_for_reader,
    extract_zip_member, list_zip_members, parse_query,
};
use parking_lot::{Mutex, RwLock};
use roaring::RoaringBitmap;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_READER_CACHE: usize = 8;
const ARCHIVE_FID_BASE: u32 = 1_000_000_000;

#[derive(Debug, Clone)]
pub struct CatalogItem {
    pub book_id: u32,
    pub bid: String,
    pub name: String,
    pub name_lower: String,
    pub rel: String,
    pub rel_lower: String,
    pub cls: String,
    pub cls_name: String,
    pub h: u8,
    pub h_label: &'static str,
    pub format: String,
    pub file_size: u64,
    pub char_count: u32,
    pub error: String,
    pub meta: BookRichMeta,
}

#[derive(Debug, Clone, Default)]
pub struct CategoryCount {
    pub name: String,
    pub total: usize,
    pub youh: usize,
    pub wuh: usize,
}

#[derive(Debug, Default)]
struct CatalogState {
    items: Vec<CatalogItem>,
    by_bid: HashMap<String, usize>,
    by_id: HashMap<u32, usize>,
    cls_counts: BTreeMap<String, CategoryCount>,
    format_counts: BTreeMap<String, usize>,
    tag_counts: HashMap<String, usize>,
    xp_counts: HashMap<String, usize>,
    domain_vocab: HashSet<String>,
    failures: Vec<Value>,
}

struct ArchiveExtractedFile {
    fid: u32,
    bid: String,
    path: PathBuf,
    display_rel: String,
    format: String,
    size: u64,
    parent_bid: String,
    parent_fid: u32,
}

struct CachedReader {
    fid: u32,
    encoding: String,
    size: u64,
    modified: Option<SystemTime>,
    book: Arc<ParsedBook>,
}

pub struct AppLibrary {
    ephemeral: bool,
    pub root: PathBuf,
    pub profile: PathBuf,
    pub index_dir: PathBuf,
    engine: RwLock<Option<Arc<NovelSearchEngine>>>,
    semantic: Arc<SemanticEngine>,
    catalog: RwLock<CatalogState>,
    scanning: AtomicBool,
    inventory_revision: AtomicU64,
    last_error: RwLock<String>,
    last_report: RwLock<Option<SyncReport>>,
    settings: RwLock<Value>,
    progress: RwLock<HashMap<String, Value>>,
    marks: RwLock<Value>,
    marks_error: Option<String>,
    marks_recovered: AtomicBool,
    reader_cache: Mutex<VecDeque<CachedReader>>,
    archive_files: RwLock<HashMap<u32, ArchiveExtractedFile>>,
    next_archive_fid: AtomicU64,
}

impl AppLibrary {
    pub fn start(root: PathBuf, profile: PathBuf) -> Arc<Self> {
        let index_dir = profile.join("search_index");
        let _ = fs::create_dir_all(&profile);
        let _ = fs::create_dir_all(&index_dir);

        let settings = load_json_file(&profile.join("settings.json"))
            .unwrap_or_else(|| json!({ "reader": {} }));
        let progress: HashMap<String, Value> = load_json_file(&profile.join("progress.json"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let marks_path = profile.join("my_marks.json");
        let (marks, marks_error, marks_recovered) = match load_marks_file(&marks_path) {
            Ok(Some(mine)) => (mine, None, false),
            primary => match load_marks_file(&profile.join("my_marks.json.bak")) {
                Ok(Some(mine)) => (mine, None, true),
                backup => {
                    let error = match (primary, backup) {
                        (Ok(None), Ok(None)) => None,
                        (Err(error), _) | (_, Err(error)) => Some(error),
                        _ => unreachable!(),
                    };
                    (default_marks(), error, false)
                }
            },
        };

        let semantic = SemanticEngine::init(&root, &index_dir);
        let lib = Arc::new(Self {
            ephemeral: false,
            root,
            profile,
            index_dir,
            engine: RwLock::new(None),
            semantic,
            catalog: RwLock::new(CatalogState::default()),
            scanning: AtomicBool::new(true),
            inventory_revision: AtomicU64::new(0),
            last_error: RwLock::new(String::new()),
            last_report: RwLock::new(None),
            settings: RwLock::new(settings),
            progress: RwLock::new(progress),
            marks: RwLock::new(marks),
            marks_error,
            marks_recovered: AtomicBool::new(marks_recovered),
            reader_cache: Mutex::new(VecDeque::with_capacity(MAX_READER_CACHE)),
            archive_files: RwLock::new(HashMap::new()),
            next_archive_fid: AtomicU64::new(ARCHIVE_FID_BASE as u64),
        });

        // 后台启动首次建库或二级元数据快检（日常打开约 50ms，零正文重扫）
        let bg = Arc::clone(&lib);
        std::thread::Builder::new()
            .name("qingjian-init".into())
            .spawn(move || {
                match NovelSearchEngine::open_or_init(&bg.root, &bg.index_dir) {
                    Ok((engine, report)) => {
                        let engine = Arc::new(engine);
                        let manifest = engine.manifest_snapshot();
                        let built = build_catalog(&manifest.books, &bg.root);
                        let (row_map, stable_map) =
                            build_semantic_bindings(&built, &manifest.books);
                        *bg.catalog.write() = built;
                        *bg.engine.write() = Some(engine);
                        *bg.last_report.write() = Some(report);
                        *bg.last_error.write() = String::new();

                        if bg.semantic.needs_legacy_build() {
                            // 先立即释放扫描态让检索秒开，再后台一次性压缩生成 ~32MB 语义缓存
                            bg.scanning.store(false, Ordering::SeqCst);
                            bg.inventory_revision.fetch_add(1, Ordering::SeqCst);
                            let sem_bg = Arc::clone(&bg);
                            let _ = std::thread::Builder::new()
                                .name("qingjian-semantic-bind".into())
                                .spawn(move || {
                                    sem_bg.semantic.bind_catalog(row_map, &stable_map);
                                    sem_bg.inventory_revision.fetch_add(1, Ordering::SeqCst);
                                });
                            return;
                        }
                        bg.semantic.bind_catalog(row_map, &stable_map);
                    }
                    Err(err) => {
                        *bg.last_error.write() = format!("初始化书库失败: {err}");
                    }
                }
                bg.scanning.store(false, Ordering::SeqCst);
                bg.inventory_revision.fetch_add(1, Ordering::SeqCst);
            })
            .expect("failed to spawn init thread");

        lib
    }

    /// A reader session only knows explicitly dropped files. It never scans a directory
    /// or loads/writes the library's index and personal records.
    pub fn start_reader(profile: PathBuf) -> Arc<Self> {
        let index_dir = profile.join("search_index");
        let semantic = SemanticEngine::init(&profile, &index_dir);
        Arc::new(Self {
            ephemeral: true,
            root: profile.clone(),
            index_dir,
            profile,
            engine: RwLock::new(None),
            semantic,
            catalog: RwLock::new(CatalogState::default()),
            scanning: AtomicBool::new(false),
            inventory_revision: AtomicU64::new(0),
            last_error: RwLock::new(String::new()),
            last_report: RwLock::new(None),
            settings: RwLock::new(json!({ "reader": {} })),
            progress: RwLock::new(HashMap::new()),
            marks: RwLock::new(default_marks()),
            marks_error: None,
            marks_recovered: AtomicBool::new(false),
            reader_cache: Mutex::new(VecDeque::with_capacity(MAX_READER_CACHE)),
            archive_files: RwLock::new(HashMap::new()),
            next_archive_fid: AtomicU64::new(ARCHIVE_FID_BASE as u64),
        })
    }

    pub fn open_reader_file(&self, path: &Path) -> Result<Value, String> {
        if !self.ephemeral {
            return Err("请在阅读模式中拖入文件".into());
        }
        let path = path
            .canonicalize()
            .map_err(|e| format!("无法打开文件: {e}"))?;
        let metadata = fs::metadata(&path).map_err(|e| format!("无法读取文件: {e}"))?;
        if !metadata.is_file() {
            return Err("请拖入一个书籍文件，不能拖入文件夹".into());
        }
        let format = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !novel_search::is_supported_book_extension(&format) {
            return Err("不支持此文件格式，请拖入 TXT、EPUB、PDF、Word 或 ZIP 等书籍文件".into());
        }
        let rel = path.to_string_lossy().into_owned();
        let mut catalog = self.catalog.write();
        let bid = if let Some(item) = catalog.items.iter().find(|item| item.rel == rel) {
            item.bid.clone()
        } else {
            let book_id = self.next_archive_fid.fetch_add(1, Ordering::SeqCst) as u32;
            let bid = format!("reader-{book_id}");
            let name = clean_book_stem(&path);
            let item = CatalogItem {
                book_id,
                bid: bid.clone(),
                name_lower: name.to_ascii_lowercase(),
                name,
                rel_lower: rel.to_ascii_lowercase(),
                rel,
                cls: String::new(),
                cls_name: String::new(),
                h: 0,
                h_label: "",
                format,
                file_size: metadata.len(),
                char_count: 0,
                error: String::new(),
                meta: BookRichMeta::default(),
            };
            let index = catalog.items.len();
            catalog.by_id.insert(book_id, index);
            catalog.by_bid.insert(bid.clone(), index);
            catalog.items.push(item);
            bid
        };
        drop(catalog);
        self.book_detail(&bid)
            .ok_or_else(|| "未找到临时书籍".into())
    }

    pub fn trigger_sync(&self) -> Result<Value, String> {
        if self.ephemeral {
            return Err("阅读模式不扫描书库".into());
        }
        if self.scanning.swap(true, Ordering::SeqCst) {
            return Ok(json!({ "ok": true, "incremental": true, "scanning": true }));
        }
        let res = (|| -> Result<SyncReport, String> {
            let eng = self.engine.read().clone();
            let report = if let Some(engine) = eng {
                let r = engine
                    .sync_incremental()
                    .map_err(|e| format!("增量检测失败: {e}"))?;
                let manifest = engine.manifest_snapshot();
                let built = build_catalog(&manifest.books, &self.root);
                let (row_map, stable_map) = build_semantic_bindings(&built, &manifest.books);
                *self.catalog.write() = built;
                self.semantic.bind_catalog(row_map, &stable_map);
                self.reader_cache.lock().clear();
                r
            } else {
                let (engine, r) = NovelSearchEngine::open_or_init(&self.root, &self.index_dir)
                    .map_err(|e| format!("建库失败: {e}"))?;
                let engine = Arc::new(engine);
                let manifest = engine.manifest_snapshot();
                let built = build_catalog(&manifest.books, &self.root);
                let (row_map, stable_map) = build_semantic_bindings(&built, &manifest.books);
                *self.catalog.write() = built;
                *self.engine.write() = Some(engine);
                self.semantic.bind_catalog(row_map, &stable_map);
                r
            };
            *self.last_report.write() = Some(report.clone());
            *self.last_error.write() = String::new();
            Ok(report)
        })();
        self.scanning.store(false, Ordering::SeqCst);
        self.inventory_revision.fetch_add(1, Ordering::SeqCst);
        let report = res?;
        Ok(json!({
            "ok": true,
            "incremental": true,
            "scanning": false,
            "rescanned_books": report.rescanned_books,
            "recovered_books": report.recovered_books,
            "added_books": report.added_books,
            "modified_books": report.modified_books,
            "deleted_books": report.deleted_books,
            "false_modified_books": report.false_modified_books,
            "renamed_books": report.renamed_books,
            "elapsed_ms": report.elapsed_ms,
        }))
    }

    pub fn progress_status(&self) -> Value {
        let scanning = self.scanning.load(Ordering::SeqCst);
        let cat = self.catalog.read();
        let total = cat.items.len();
        let errors = cat.failures.len();
        let last_err = self.last_error.read().clone();
        json!({
            "scanning": scanning,
            "scan_phase": if scanning { "enumerating" } else { "idle" },
            "scan_processed": total,
            "scan_total": total,
            "indexing_files": false,
            "indexing": false,
            "indexing_vectors": false,
            "body_ready": !scanning && self.engine.read().is_some(),
            "index_processed": total,
            "index_total": total,
            "files": total,
            "errors": errors,
            "paused": false,
            "error": last_err,
            "inventory_revision": self.inventory_revision.load(Ordering::SeqCst),
        })
    }

    pub fn summary(&self) -> Value {
        let mut status = self.progress_status();
        let cat = self.catalog.read();
        if let Some(obj) = status.as_object_mut() {
            obj.insert("root".into(), json!(self.root.to_string_lossy()));
            obj.insert("profile".into(), json!(self.profile.to_string_lossy()));
            obj.insert("formats".into(), json!(cat.format_counts));
            obj.insert("failures".into(), json!(cat.failures));
            obj.insert("semantic".into(), self.semantic_status());
            if let Some(rep) = self.last_report.read().as_ref() {
                obj.insert(
                    "last_sync".into(),
                    json!({
                        "rescanned": rep.rescanned_books,
                        "recovered": rep.recovered_books,
                        "false_modified": rep.false_modified_books,
                        "renamed": rep.renamed_books,
                        "elapsed_ms": rep.elapsed_ms,
                    }),
                );
            }
        }
        status
    }

    pub fn stats(&self) -> Value {
        let cat = self.catalog.read();
        let mut cls_counts = serde_json::Map::new();
        for (k, v) in &cat.cls_counts {
            cls_counts.insert(
                k.clone(),
                json!({
                    "name": v.name,
                    "total": v.total,
                    "youh": v.youh,
                    "wuh": v.wuh,
                }),
            );
        }
        json!({
            "n_books": cat.items.len(),
            "local_books": cat.items.len(),
            "cls_counts": cls_counts,
        })
    }

    pub fn tags_summary(&self) -> Value {
        let cat = self.catalog.read();
        let mut tags: Vec<(&String, &usize)> = cat.tag_counts.iter().collect();
        tags.sort_unstable_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let mut xps: Vec<(&String, &usize)> = cat.xp_counts.iter().collect();
        xps.sort_unstable_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        json!({
            "tags": tags.into_iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "xps": xps.into_iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        })
    }

    pub fn semantic_status(&self) -> Value {
        self.semantic.status_json()
    }

    pub fn semantic_unload(&self) -> Value {
        let released = self.semantic.unload();
        let mut status = self.semantic.status_json();
        if let Some(obj) = status.as_object_mut() {
            obj.insert("ok".into(), json!(true));
            obj.insert("released".into(), json!(released));
        }
        status
    }

    /// 生成或增量更新轻量量化语义缓存（优先压缩现成 `book_vecs.f32.npy`，再增量编码无向量的新增本地书）。
    pub fn semantic_build(&self) -> Result<Value, String> {
        if self.ephemeral {
            return Err("阅读模式不构建语义索引".into());
        }
        let _ = self.semantic.build_quantized_from_legacy();

        let Some(engine) = self.engine.read().clone() else {
            return Err("书库尚未初始化完成".into());
        };
        let manifest = engine.manifest_snapshot();
        let cat = self.catalog.read();
        let (row_map, stable_map) = build_semantic_bindings(&cat, &manifest.books);
        self.semantic.bind_catalog(row_map, &stable_map);

        let mut added_local = 0usize;
        if self.semantic.is_available() {
            let mut local_inputs: Vec<(u32, u32, String)> = Vec::new();
            let stable_by_book: HashMap<u32, u32> = manifest
                .books
                .iter()
                .map(|b| (b.book_id, b.stable_book_id))
                .collect();
            for item in &cat.items {
                if item.meta.jsonl_row.is_some() {
                    continue;
                }
                let Some(&stable_id) = stable_by_book.get(&item.book_id) else {
                    continue;
                };
                let mut text = item.name.clone();
                if !item.meta.intro.is_empty() {
                    text.push(' ');
                    text.push_str(&item.meta.intro);
                } else {
                    let passages = engine.extract_book_candidate_passages(item.book_id, 2, true);
                    for p in passages {
                        text.push(' ');
                        text.push_str(&p.text);
                    }
                }
                local_inputs.push((item.book_id, stable_id, text));
                if local_inputs.len() >= 512 {
                    break;
                }
            }
            if !local_inputs.is_empty() {
                added_local = self.semantic.index_local_books(&local_inputs)?;
            }
        }

        let mut status = self.semantic.status_json();
        if let Some(obj) = status.as_object_mut() {
            obj.insert("ok".into(), json!(true));
            obj.insert("added_local".into(), json!(added_local));
        }
        Ok(status)
    }

    pub fn book_detail(&self, bid: &str) -> Option<Value> {
        let cat = self.catalog.read();
        let &idx = cat.by_bid.get(bid)?;
        let item = &cat.items[idx];
        let progress = Some(self.progress_for_file(bid, item.book_id));
        let file = self.item_to_book_file(item);
        let mut book = self.item_to_book_json(item, progress);
        if let Some(obj) = book.as_object_mut() {
            obj.insert("desktop_files".into(), json!([file]));
            obj.insert("exists".into(), json!(true));
            obj.insert(
                "files".into(),
                json!([self.root.join(&item.rel).to_string_lossy()]),
            );
        }
        Some(json!({ "book": book }))
    }

    pub fn file_info(&self, fid: u32) -> Option<Value> {
        if let Some(af) = self.archive_files.read().get(&fid) {
            return Some(json!({
                "id": af.fid,
                "rel": af.display_rel,
                "bid": af.bid,
                "size": af.size,
                "format": af.format,
                "present": 1,
                "state": "ok",
                "error": "",
                "archive_member": af.display_rel,
            }));
        }
        let cat = self.catalog.read();
        let &idx = cat.by_id.get(&fid)?;
        Some(self.item_to_book_file(&cat.items[idx]))
    }

    pub fn resolve_file_path(&self, fid: Option<u32>, bid: Option<&str>) -> Option<PathBuf> {
        if let Some(fid) = fid {
            if let Some(af) = self.archive_files.read().get(&fid) {
                return Some(af.path.clone());
            }
            let cat = self.catalog.read();
            let &idx = cat.by_id.get(&fid)?;
            return Some(self.root.join(&cat.items[idx].rel));
        }
        if let Some(bid) = bid {
            let cat = self.catalog.read();
            let &idx = cat.by_bid.get(bid)?;
            return Some(self.root.join(&cat.items[idx].rel));
        }
        None
    }

    pub fn find(&self, req: &Value) -> Value {
        let raw_q = req.get("q").and_then(Value::as_str).unwrap_or("").trim();
        let all_results = req
            .get("all_results")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let page = if all_results {
            1
        } else {
            req.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as usize
        };
        let requested_size = req
            .get("size")
            .and_then(Value::as_u64)
            .unwrap_or(40)
            .clamp(1, 200) as usize;
        let scope = req.get("scope").and_then(Value::as_str).unwrap_or("all");
        let view = req.get("view").and_then(Value::as_str).unwrap_or("library");

        let cls_filter: Option<HashSet<String>> = req
            .get("cls")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .filter(|s: &HashSet<String>| !s.is_empty());
        let h_filter = req.get("h").and_then(Value::as_str).unwrap_or("");
        let format_filter = req
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let wc_filter = req.get("wc").and_then(Value::as_str).unwrap_or("");
        let path_filter = req
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        // 解析结构化查询（精确短语、顺序 >>、邻近 ~N、-剧情排除、--严格字面排除）
        let parsed = parse_query(raw_q);
        let filter_banter = req
            .get("filter_banter")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let proximity_raw = req
            .get("proximity")
            .and_then(Value::as_str)
            .unwrap_or("scene");
        let proximity_mode = if proximity_raw == "book" {
            ProximityMode::WholeBook
        } else {
            ProximityMode::SceneWindow
        };
        let window_chars = req
            .get("window_chars")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_SCENE_WINDOW_CHARS);
        let show_folded = req
            .get("show_folded")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let tags_inc: Vec<String> = req
            .get("tags_inc")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let tags_exc: Vec<String> = req
            .get("tags_exc")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let blocked_groups: Vec<String> = req
            .get("blocked_groups")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let topic_filter = req
            .get("topic")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let sort_mode = req
            .get("sort")
            .and_then(Value::as_str)
            .unwrap_or("relevance");

        let mut group_excl_terms: Vec<String> = Vec::new();
        for gid in &blocked_groups {
            for &kw in risk_group_keywords(gid) {
                let low = kw.to_ascii_lowercase();
                if !group_excl_terms.contains(&low) {
                    group_excl_terms.push(low);
                }
            }
        }

        let pos_terms = parsed.positive_terms.clone();
        let pos_lower: Vec<String> = pos_terms.iter().map(|s| s.to_ascii_lowercase()).collect();
        let neg_terms: Vec<String> = parsed
            .exclusions
            .iter()
            .map(|e| e.text.to_ascii_lowercase())
            .collect();
        let strict_neg_terms: Vec<String> = parsed
            .exclusions
            .iter()
            .filter(|e| e.strictness == ExclusionStrictness::Literal)
            .map(|e| e.text.to_ascii_lowercase())
            .collect();
        let search_meta = json!({
            "filter_banter": filter_banter,
            "proximity": if parsed.custom_window_chars.is_some() || proximity_mode == ProximityMode::SceneWindow {
                "scene"
            } else {
                "book"
            },
            "window_chars": parsed.custom_window_chars.unwrap_or(window_chars),
            "ordered": parsed.has_order_constraint(),
            "positive_terms": pos_terms,
            "excluded_terms": neg_terms,
            "strict_excluded_terms": strict_neg_terms,
            "sort": sort_mode,
            "topic": topic_filter,
        });

        // 视图范围集合（收藏 / 最近阅读）
        let fav_bids: HashMap<String, String> = if view == "favorites" {
            self.marks
                .read()
                .get("books")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter(|(_, v)| v.get("like").and_then(Value::as_bool).unwrap_or(false))
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.get("ts")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let recent_bids: HashMap<String, String> = if view == "recent" {
            self.progress
                .read()
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.get("updated")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )
                })
                .collect()
        } else {
            HashMap::new()
        };

        let cat = self.catalog.read();
        let progress_map = self.progress.read();

        let size = if all_results {
            cat.items.len().max(1)
        } else {
            requested_size
        };

        // 1. 先按分类、有H/无H、格式、字数、路径、视图与 -排除词构建允许的候选集与 RoaringBitmap
        let mut allowed_indices: Vec<usize> = Vec::new();
        let mut allowed_bm = RoaringBitmap::new();

        for (idx, item) in cat.items.iter().enumerate() {
            if view == "favorites" && !fav_bids.contains_key(&item.bid) {
                continue;
            }
            if view == "recent" && !recent_bids.contains_key(&item.bid) {
                continue;
            }
            if view == "library" {
                if let Some(ref cls_set) = cls_filter
                    && !cls_set.contains(&item.cls)
                {
                    continue;
                }
                if !h_filter.is_empty() && item.h.to_string() != h_filter {
                    continue;
                }
            }
            if !format_filter.is_empty() && item.format != format_filter {
                continue;
            }
            if !wc_filter.is_empty() && !matches_wc(item.char_count, wc_filter) {
                continue;
            }
            if !path_filter.is_empty() && !item.rel_lower.contains(&path_filter) {
                continue;
            }
            if !tags_inc.is_empty()
                && !tags_inc
                    .iter()
                    .all(|t| item.meta.tags_lower.iter().any(|it| it == t))
            {
                continue;
            }
            if !tags_exc.is_empty()
                && tags_exc
                    .iter()
                    .any(|t| item.meta.tags_lower.iter().any(|it| it == t))
            {
                continue;
            }
            if !group_excl_terms.is_empty()
                && group_excl_terms.iter().any(|kw| {
                    let strictness = if filter_banter {
                        ExclusionStrictness::PlotOnly
                    } else {
                        ExclusionStrictness::Literal
                    };
                    meta_matches_exclusion(
                        &item.name_lower,
                        &item.rel_lower,
                        &item.meta,
                        kw,
                        strictness,
                    )
                })
            {
                continue;
            }
            if !parsed.exclusions.is_empty()
                && parsed.exclusions.iter().any(|excl| {
                    let effective_strictness = if filter_banter {
                        excl.strictness
                    } else {
                        ExclusionStrictness::Literal
                    };
                    meta_matches_exclusion(
                        &item.name_lower,
                        &item.rel_lower,
                        &item.meta,
                        &excl.text.to_ascii_lowercase(),
                        effective_strictness,
                    )
                })
            {
                continue;
            }
            allowed_indices.push(idx);
            allowed_bm.insert(item.book_id);
        }

        // 题材快捷预设筛选（先看书名/分类/标签/简介，再对剩余书做抗吐槽正文快速核对）
        if !topic_filter.is_empty() {
            let topic_kws = topic_preset_keywords(&topic_filter);
            if !topic_kws.is_empty() {
                let mut topic_matched = RoaringBitmap::new();
                let mut topic_remaining = RoaringBitmap::new();
                for &idx in &allowed_indices {
                    let item = &cat.items[idx];
                    let cls_low = item.cls_name.to_ascii_lowercase();
                    let meta_hit = topic_kws.iter().any(|&kw| {
                        let kw_l = kw.to_ascii_lowercase();
                        item.name_lower.contains(&kw_l)
                            || item.rel_lower.contains(&kw_l)
                            || cls_low.contains(&kw_l)
                            || item
                                .meta
                                .tags_lower
                                .iter()
                                .any(|t| t == &kw_l || t.contains(&kw_l))
                            || intro_matches_term(
                                &item.meta.intro,
                                &item.meta.intro_lower,
                                &kw_l,
                                filter_banter,
                            )
                    });
                    if meta_hit {
                        topic_matched.insert(item.book_id);
                    } else {
                        topic_remaining.insert(item.book_id);
                    }
                }
                if !topic_remaining.is_empty()
                    && let Some(engine) = self.engine.read().clone()
                {
                    let strictness = if filter_banter {
                        ExclusionStrictness::PlotOnly
                    } else {
                        ExclusionStrictness::Literal
                    };
                    for &kw in topic_kws.iter().take(4) {
                        if topic_remaining.is_empty() {
                            break;
                        }
                        if let Ok(hits) =
                            engine.find_exclusion_matches(kw, strictness, &topic_remaining)
                        {
                            topic_matched |= &hits;
                            topic_remaining -= &hits;
                        }
                    }
                }
                allowed_bm &= &topic_matched;
                allowed_indices.retain(|&idx| allowed_bm.contains(cat.items[idx].book_id));
            }
        }

        // 正文排除：默认 -词 与风险组仅排除真实剧情（避免角色吐槽误杀），--词 严格字面排除
        if scope != "title"
            && (!parsed.exclusions.is_empty() || !group_excl_terms.is_empty())
            && let Some(engine) = self.engine.read().clone()
        {
            for excl in &parsed.exclusions {
                let effective_strictness = if filter_banter {
                    excl.strictness
                } else {
                    ExclusionStrictness::Literal
                };
                match engine.find_exclusion_matches(&excl.text, effective_strictness, &allowed_bm) {
                    Ok(excluded_ids) => {
                        allowed_bm -= &excluded_ids;
                    }
                    Err(error) => return json!({"error": format!("排除词检索失败：{error}")}),
                }
            }
            let group_strictness = if filter_banter {
                ExclusionStrictness::PlotOnly
            } else {
                ExclusionStrictness::Literal
            };
            for kw in &group_excl_terms {
                if allowed_bm.is_empty() {
                    break;
                }
                match engine.find_exclusion_matches(kw, group_strictness, &allowed_bm) {
                    Ok(excluded_ids) => {
                        allowed_bm -= &excluded_ids;
                    }
                    Err(error) => return json!({"error": format!("风险组排除失败：{error}")}),
                }
            }
            allowed_indices.retain(|&idx| allowed_bm.contains(cat.items[idx].book_id));
        }
        // 2. 无关键词：直接按当前视图或所选排序方式分页返回
        if !parsed.has_positive() {
            match sort_mode {
                "wc_desc" => {
                    allowed_indices.sort_unstable_by(|&a, &b| {
                        cat.items[b]
                            .char_count
                            .cmp(&cat.items[a].char_count)
                            .then_with(|| cat.items[a].book_id.cmp(&cat.items[b].book_id))
                    });
                }
                "wc_asc" => {
                    allowed_indices.sort_unstable_by(|&a, &b| {
                        cat.items[a]
                            .char_count
                            .cmp(&cat.items[b].char_count)
                            .then_with(|| cat.items[a].book_id.cmp(&cat.items[b].book_id))
                    });
                }
                "newest" => {
                    allowed_indices
                        .sort_unstable_by(|&a, &b| cat.items[b].book_id.cmp(&cat.items[a].book_id));
                }
                _ => match view {
                    "recent" => {
                        allowed_indices.sort_unstable_by(|&a, &b| {
                            let ta = recent_bids
                                .get(&cat.items[a].bid)
                                .map(String::as_str)
                                .unwrap_or("");
                            let tb = recent_bids
                                .get(&cat.items[b].bid)
                                .map(String::as_str)
                                .unwrap_or("");
                            tb.cmp(ta)
                        });
                    }
                    "favorites" => {
                        allowed_indices.sort_unstable_by(|&a, &b| {
                            let ta = fav_bids
                                .get(&cat.items[a].bid)
                                .map(String::as_str)
                                .unwrap_or("");
                            let tb = fav_bids
                                .get(&cat.items[b].bid)
                                .map(String::as_str)
                                .unwrap_or("");
                            tb.cmp(ta)
                        });
                    }
                    "new" => {
                        allowed_indices.sort_unstable_by(|&a, &b| {
                            cat.items[b].book_id.cmp(&cat.items[a].book_id)
                        });
                    }
                    _ => {}
                },
            }

            let total = allowed_indices.len();
            let offset = (page - 1).saturating_mul(size);
            let page_results: Vec<Value> = allowed_indices
                .into_iter()
                .skip(offset)
                .take(size)
                .map(|idx| {
                    let item = &cat.items[idx];
                    let prog = progress_map.get(&item.bid).cloned();
                    json!({
                        "book": self.item_to_book_json(item, prog),
                        "score": 0.0,
                        "hits": [],
                    })
                })
                .collect();

            return json!({
                "results": page_results,
                "total": total,
                "page": page,
                "size": size,
                "excluded_terms": neg_terms,
                "search_meta": search_meta,
                "indexing": self.scanning.load(Ordering::SeqCst),
            });
        }

        // 2.5 专属「剧情语义」搜索模式（阶段三：INT8 书级 + 1-bit 采样段粗排 -> 非吐槽原文段落验证与重排）
        if scope == "semantic" {
            return self.run_semantic_only_search(
                &cat,
                &progress_map,
                &pos_terms,
                &neg_terms,
                &allowed_bm,
                &allowed_indices,
                filter_banter,
                sort_mode,
                page,
                size,
                &search_meta,
            );
        }

        // 3. 字段加权检索：书名/标签/简介（抗否定检查）+ Rust 精确邻近与抗吐槽正文精扫 + 自动回退
        let pos_joined_lower = pos_lower.join(" ");
        let mut title_hits: Vec<(usize, MetadataMatch)> = Vec::new();
        let mut title_id_set: HashSet<u32> = HashSet::new();

        if scope != "body" && !show_folded {
            for &idx in &allowed_indices {
                let item = &cat.items[idx];
                if let Some(meta_match) = score_catalog_metadata(
                    item,
                    &pos_lower,
                    &pos_joined_lower,
                    &parsed.ordered_pairs,
                    scope == "title",
                    filter_banter,
                ) {
                    title_hits.push((idx, meta_match));
                    title_id_set.insert(item.book_id);
                }
            }
            title_hits.sort_unstable_by(|a, b| {
                b.1.score
                    .total_cmp(&a.1.score)
                    .then_with(|| cat.items[a.0].book_id.cmp(&cat.items[b.0].book_id))
            });
        }

        let offset = (page - 1).saturating_mul(size);

        // 仅搜书名
        if scope == "title" {
            let total = title_hits.len();
            let results: Vec<Value> = title_hits
                .into_iter()
                .skip(offset)
                .take(size)
                .map(|(idx, meta_match)| {
                    let item = &cat.items[idx];
                    let prog = progress_map.get(&item.bid).cloned();
                    json!({
                        "book": self.item_to_book_json(item, prog),
                        "score": meta_match.score,
                        "hits": [],
                    })
                })
                .collect();
            return json!({
                "results": results,
                "total": total,
                "page": page,
                "size": size,
                "excluded_terms": neg_terms,
                "folded_banter_total": 0,
                "showing_folded_banter": false,
                "search_meta": search_meta,
                "indexing": self.scanning.load(Ordering::SeqCst),
            });
        }

        // 搜正文（或综合：先展示书名/标签/简介高纯度命中，再衔接精确抗吐槽正文、自动全书共现与语义剧情）
        let engine_opt = self.engine.read().clone();
        let mut body_allowed = allowed_bm;

        if scope == "all" && !show_folded {
            for &tid in &title_id_set {
                body_allowed.remove(tid);
            }
        }

        let title_total = if scope == "all" && !show_folded {
            title_hits.len()
        } else {
            0
        };
        let mut results: Vec<Value> = Vec::with_capacity(size);

        let search_opts = SearchOptions {
            proximity_mode,
            window_chars,
            banter_mode: if filter_banter {
                BanterFilterMode::FilterBanter
            } else {
                BanterFilterMode::IncludeAll
            },
            max_snippets_per_book: 3,
            show_folded_banter: show_folded,
        };

        // 先填充落在本页的书名/标签/简介命中，并尽可能附带真实正文匹配片段，确保每条结果都展示匹配内容
        if scope == "all" && !show_folded && offset < title_total {
            for (idx, meta_match) in title_hits.iter().skip(offset).take(size) {
                let item = &cat.items[*idx];
                let prog = progress_map.get(&item.bid).cloned();
                let mut hits: Vec<Value> = Vec::new();

                if let Some(ref engine) = engine_opt {
                    let mut body_match =
                        engine.extract_matching_snippets(item.book_id, &parsed, &search_opts);
                    if body_match.is_none()
                        && pos_terms.len() > 1
                        && parsed.custom_window_chars.is_none()
                    {
                        let mut wb_opts = search_opts.clone();
                        wb_opts.proximity_mode = ProximityMode::WholeBook;
                        body_match =
                            engine.extract_matching_snippets(item.book_id, &parsed, &wb_opts);
                    }
                    if let Some(bm) = body_match {
                        for (seq, ev) in bm.snippets.into_iter().take(2).enumerate() {
                            let snippet = match ev.chapter_title {
                                Some(ref ch) => format!("【{ch}】{}", ev.paragraph_text),
                                None => ev.paragraph_text,
                            };
                            hits.push(json!({
                                "text": snippet,
                                "seq": seq,
                                "hl": pos_terms,
                                "reality": ev.reality_kind.code(),
                                "reality_label": ev.reality_kind.label(),
                                "chapter": ev.chapter_title,
                            }));
                        }
                    }
                }

                if let Some(ref text) = meta_match.intro_excerpt {
                    hits.push(json!({
                        "text": format!("【简介】{text}"),
                        "seq": hits.len(),
                        "hl": pos_terms,
                        "reality": "intro",
                        "reality_label": "简介",
                        "chapter": null,
                    }));
                }

                if hits.is_empty() && !meta_match.matched_tags.is_empty() {
                    hits.push(json!({
                        "text": format!("命中标签：{}", meta_match.matched_tags.join(" · ")),
                        "seq": 0,
                        "hl": pos_terms,
                        "reality": "intro",
                        "reality_label": "标签",
                        "chapter": null,
                    }));
                }

                if hits.is_empty() && meta_match.matched_title {
                    hits.push(json!({
                        "text": format!("书名匹配：{}", item.name),
                        "seq": 0,
                        "hl": pos_terms,
                        "reality": "intro",
                        "reality_label": "书名",
                        "chapter": null,
                    }));
                }

                results.push(json!({
                    "book": self.item_to_book_json(item, prog),
                    "score": meta_match.score,
                    "hits": hits,
                }));
            }
        }

        let body_offset = offset.saturating_sub(title_total);
        let body_needed = size.saturating_sub(results.len());
        let mut body_total = 0usize;
        let mut whole_total = 0usize;
        let mut relaxed_total = 0usize;
        let mut folded_banter_total = 0usize;
        let mut remaining_after_body = body_allowed.clone();
        let mut semantic_total = 0usize;
        let mut semantic_used = false;
        let semantic_is_loaded_now = self.semantic.is_loaded();

        if let Some(engine) = engine_opt.clone()
            && !body_allowed.is_empty()
        {
            let page_res = match engine.search_parsed(
                &parsed,
                body_offset,
                body_needed,
                Some(&body_allowed),
                &search_opts,
            ) {
                Ok(result) => result,
                Err(error) => return json!({"error": format!("正文检索失败：{error}")}),
            };
            body_total = page_res.total_matched_books as usize;
            folded_banter_total = page_res.folded_banter_books as usize;
            if let Some(tier1_bm) =
                engine.search_cached_matched_bitmap(&parsed, Some(&body_allowed), &search_opts)
            {
                remaining_after_body -= &tier1_bm;
            }
            for book_hit in page_res.hits {
                remaining_after_body.remove(book_hit.book_id);
                if let Some(&idx) = cat.by_id.get(&book_hit.book_id) {
                    let item = &cat.items[idx];
                    let prog = progress_map.get(&item.bid).cloned();
                    let row = self.build_body_hit_row(
                        item,
                        prog,
                        book_hit,
                        &pos_terms,
                        filter_banter,
                        show_folded,
                        semantic_is_loaded_now,
                        false,
                    );
                    results.push(row);
                }
            }

            // Tier 2 自动全书共现补全：综合模式多词查询（未显式写 ~N）先排同场景命中，再自动衔接全书共现，
            // 让用户无需手动切换「同场景 / 全书」也不会因跨章共现而搜不到内容。
            if scope == "all"
                && !show_folded
                && pos_terms.len() > 1
                && parsed.custom_window_chars.is_none()
                && proximity_mode == ProximityMode::SceneWindow
                && !remaining_after_body.is_empty()
            {
                let mut wb_opts = search_opts.clone();
                wb_opts.proximity_mode = ProximityMode::WholeBook;
                let wb_offset = offset.saturating_sub(title_total + body_total);
                let wb_needed = size.saturating_sub(results.len());
                if let Ok(wb_res) = engine.search_parsed(
                    &parsed,
                    wb_offset,
                    wb_needed,
                    Some(&remaining_after_body),
                    &wb_opts,
                ) {
                    whole_total = wb_res.total_matched_books as usize;
                    if let Some(tier2_bm) = engine.search_cached_matched_bitmap(
                        &parsed,
                        Some(&remaining_after_body),
                        &wb_opts,
                    ) {
                        remaining_after_body -= &tier2_bm;
                    }
                    for book_hit in wb_res.hits {
                        remaining_after_body.remove(book_hit.book_id);
                        if let Some(&idx) = cat.by_id.get(&book_hit.book_id) {
                            let item = &cat.items[idx];
                            let prog = progress_map.get(&item.bid).cloned();
                            let row = self.build_body_hit_row(
                                item,
                                prog,
                                book_hit,
                                &pos_terms,
                                filter_banter,
                                false,
                                semantic_is_loaded_now,
                                false,
                            );
                            results.push(row);
                        }
                    }
                }
            }

            // Tier 3A 智能分词（书库词典 + PMI DP）+ 实时 IDF 动态权重 + 同义词扩展 + 多词部分命中（Quorum）：
            // - 无标点长句不再机械 2 字硬切，而是自动切出真实核心词并丢弃口语虚词；
            // - 多词不再一缺即 0，按全库 IDF 稀有度优先保核心词、放宽泛词；
            // - 同义/近义词组（如 背叛≈出卖/告密、洗脑≈催眠）在精确结果之后自动补召回，同样过抗吐槽过滤。
            let exact_so_far = title_total + body_total + whole_total;
            if scope == "all"
                && !show_folded
                && !parsed.has_quoted
                && !parsed.has_order_constraint()
                && !remaining_after_body.is_empty()
            {
                let smart_keywords =
                    nlp::extract_smart_keywords(&pos_terms, &cat.domain_vocab, Some(&engine));
                let plan = nlp::plan_weighted_concepts(&smart_keywords, &engine, true);
                let segmented_changed = smart_keywords != pos_terms;
                let need_weighted = !plan.groups.is_empty()
                    && (segmented_changed
                        || (plan.has_synonym_expansion && exact_so_far < 25)
                        || (plan.groups.len() >= 3 && exact_so_far < 20));
                if need_weighted {
                    let rel_offset = offset.saturating_sub(exact_so_far);
                    let rel_needed = size.saturating_sub(results.len());
                    if let Ok(weighted_res) = engine.search_weighted_concepts(
                        &plan.groups,
                        plan.min_groups,
                        plan.min_idf_ratio,
                        rel_offset,
                        rel_needed,
                        Some(&remaining_after_body),
                        &search_opts,
                    ) {
                        relaxed_total = weighted_res.total_matched_books as usize;
                        remaining_after_body -= &weighted_res.all_matched_ids;
                        for w_hit in weighted_res.hits {
                            if let Some(&idx) = cat.by_id.get(&w_hit.book_match.book_id) {
                                let item = &cat.items[idx];
                                let prog = progress_map.get(&item.bid).cloned();
                                let hl = if w_hit.matched_terms.is_empty() {
                                    &plan.all_highlight_terms
                                } else {
                                    &w_hit.matched_terms
                                };
                                let row = self.build_body_hit_row(
                                    item,
                                    prog,
                                    w_hit.book_match,
                                    hl,
                                    filter_banter,
                                    false,
                                    semantic_is_loaded_now,
                                    w_hit.used_synonym,
                                );
                                results.push(row);
                            }
                        }
                    }
                }
            }
        }

        // Tier 3B 综合模式下自动语义剧情融合：
        // - 自然长句（>= 6 字）始终启用语义补全（阈值 0.38）；
        // - 短关键词（2~5 字）在字面+同义命中不足 20 本时同样启用高精度语义补全（阈值 0.48），
        //   覆盖“文中未出现原词、但表达相近含义”的跨措辞书目。
        let keyword_total = title_total + body_total + whole_total + relaxed_total;
        let q_char_len = raw_q.chars().count();
        let looks_like_plot_sentence =
            q_char_len >= 6 && !parsed.has_quoted && !parsed.has_order_constraint();
        let short_semantic_assist = q_char_len >= 2
            && !parsed.has_quoted
            && !parsed.has_order_constraint()
            && keyword_total < 20;
        if scope == "all"
            && !show_folded
            && self.semantic.is_available()
            && self.semantic.has_vectors()
            && (looks_like_plot_sentence || short_semantic_assist)
            && !remaining_after_body.is_empty()
        {
            let sem_query = pos_terms.join(" ");
            let sim_floor = if looks_like_plot_sentence { 0.38 } else { 0.48 };
            if let Ok(q_vec) = self.semantic.embed_query(&sem_query) {
                let recalled: Vec<(u32, f32)> = self
                    .semantic
                    .recall_books(&q_vec, &remaining_after_body, 40)
                    .into_iter()
                    .filter(|&(_, s)| s >= sim_floor)
                    .collect();
                semantic_total = recalled.len();
                semantic_used = !recalled.is_empty();
                let sem_offset = offset.saturating_sub(keyword_total);
                let sem_needed = size.saturating_sub(results.len());
                if sem_needed > 0 && sem_offset < recalled.len() {
                    let slice =
                        &recalled[sem_offset..(sem_offset + sem_needed).min(recalled.len())];
                    let sem_rows = self.build_semantic_rows(
                        &cat,
                        &progress_map,
                        engine_opt.as_deref(),
                        &q_vec,
                        &pos_terms,
                        slice,
                        filter_banter,
                    );
                    results.extend(sem_rows);
                }
            }
        }

        // 支持非默认排序模式（字数降序 / 字数升序 / 最新加入）
        apply_result_sort(&mut results, sort_mode);

        json!({
            "results": results,
            "total": keyword_total + semantic_total,
            "page": page,
            "size": size,
            "excluded_terms": neg_terms,
            "folded_banter_total": folded_banter_total,
            "showing_folded_banter": show_folded,
            "semantic_used": semantic_used,
            "search_meta": search_meta,
            "indexing": self.scanning.load(Ordering::SeqCst),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_body_hit_row(
        &self,
        item: &CatalogItem,
        prog: Option<Value>,
        book_hit: novel_search::BookSearchMatch,
        hl_terms: &[String],
        filter_banter: bool,
        show_folded: bool,
        semantic_is_loaded_now: bool,
        used_synonym: bool,
    ) -> Value {
        let mut border_flagged = false;
        if filter_banter
            && !show_folded
            && semantic_is_loaded_now
            && matches!(
                book_hit.best_reality,
                novel_search::HitRealityKind::FactualDialogue
                    | novel_search::HitRealityKind::FactualThought
            )
            && let Some(first_ev) = book_hit.snippets.first()
            && self
                .semantic
                .check_borderline_if_loaded(&first_ev.paragraph_text)
                == Some(true)
        {
            border_flagged = true;
        }
        let hits_json: Vec<Value> = book_hit
            .snippets
            .into_iter()
            .enumerate()
            .map(|(seq, ev)| {
                let snippet = match ev.chapter_title {
                    Some(ref ch) => format!("【{ch}】{}", ev.paragraph_text),
                    None => ev.paragraph_text,
                };
                let label = if border_flagged {
                    "疑似吐槽".to_string()
                } else if used_synonym {
                    format!("近义·{}", ev.reality_kind.label())
                } else {
                    ev.reality_kind.label().to_string()
                };
                json!({
                    "text": snippet,
                    "seq": seq,
                    "hl": hl_terms,
                    "reality": if border_flagged { "banter" } else { ev.reality_kind.code() },
                    "reality_label": label,
                    "chapter": ev.chapter_title,
                })
            })
            .collect();
        let adj_score = if border_flagged {
            (book_hit.score * 0.25 * 10.0).round() / 10.0
        } else {
            (book_hit.score * 10.0).round() / 10.0
        };
        json!({
            "book": self.item_to_book_json(item, prog),
            "score": adj_score,
            "folded": book_hit.folded_banter || border_flagged,
            "hits": hits_json,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_semantic_only_search(
        &self,
        cat: &CatalogState,
        progress_map: &HashMap<String, Value>,
        pos_terms: &[String],
        neg_terms: &[String],
        allowed_bm: &RoaringBitmap,
        allowed_indices: &[usize],
        filter_banter: bool,
        sort_mode: &str,
        page: usize,
        size: usize,
        search_meta: &Value,
    ) -> Value {
        if !self.semantic.is_available() {
            return json!({
                "results": [],
                "total": 0,
                "page": page,
                "size": size,
                "excluded_terms": neg_terms,
                "folded_banter_total": 0,
                "showing_folded_banter": false,
                "semantic_used": false,
                "semantic_error": "未检测到本地 ONNX 语义模型（需 onnxruntime.dll 与 bge-small-zh-v1.5），可切换「综合」或「正文」精确搜索",
                "search_meta": search_meta,
                "indexing": self.scanning.load(Ordering::SeqCst),
            });
        }

        let engine_opt = self.engine.read().clone();

        // 若本地小书库尚未生成向量（<= 160 本），首次剧情语义搜索时自动按需编码并持久化
        if !self.semantic.has_vectors()
            && allowed_indices.len() <= 160
            && let Some(ref engine) = engine_opt
        {
            let manifest = engine.manifest_snapshot();
            let stable_by_book: HashMap<u32, u32> = manifest
                .books
                .iter()
                .map(|b| (b.book_id, b.stable_book_id))
                .collect();
            let mut inputs = Vec::new();
            for &idx in allowed_indices {
                let item = &cat.items[idx];
                let Some(&stable_id) = stable_by_book.get(&item.book_id) else {
                    continue;
                };
                let mut text = item.name.clone();
                if !item.meta.intro.is_empty() {
                    text.push(' ');
                    text.push_str(&item.meta.intro);
                } else {
                    for p in engine.extract_book_candidate_passages(item.book_id, 2, filter_banter)
                    {
                        text.push(' ');
                        text.push_str(&p.text);
                    }
                }
                inputs.push((item.book_id, stable_id, text));
            }
            if let Err(err) = self.semantic.index_local_books(&inputs) {
                return json!({
                    "results": [],
                    "total": 0,
                    "page": page,
                    "size": size,
                    "excluded_terms": neg_terms,
                    "semantic_used": false,
                    "semantic_error": err,
                    "search_meta": search_meta,
                    "indexing": self.scanning.load(Ordering::SeqCst),
                });
            }
        }

        let sem_query = pos_terms.join(" ");
        let q_vec = match self.semantic.embed_query(&sem_query) {
            Ok(v) => v,
            Err(err) => {
                return json!({
                    "results": [],
                    "total": 0,
                    "page": page,
                    "size": size,
                    "excluded_terms": neg_terms,
                    "semantic_used": false,
                    "semantic_error": err,
                    "search_meta": search_meta,
                    "indexing": self.scanning.load(Ordering::SeqCst),
                });
            }
        };

        let recalled = self.semantic.recall_books(&q_vec, allowed_bm, 120);
        let total = recalled.len();
        let offset = (page - 1).saturating_mul(size);
        let slice = if offset < recalled.len() {
            &recalled[offset..(offset + size).min(recalled.len())]
        } else {
            &[]
        };
        let mut results = self.build_semantic_rows(
            cat,
            progress_map,
            engine_opt.as_deref(),
            &q_vec,
            pos_terms,
            slice,
            filter_banter,
        );
        apply_result_sort(&mut results, sort_mode);

        json!({
            "results": results,
            "total": total,
            "page": page,
            "size": size,
            "excluded_terms": neg_terms,
            "folded_banter_total": 0,
            "showing_folded_banter": false,
            "semantic_used": true,
            "search_meta": search_meta,
            "indexing": self.scanning.load(Ordering::SeqCst),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_semantic_rows(
        &self,
        cat: &CatalogState,
        progress_map: &HashMap<String, Value>,
        engine_opt: Option<&NovelSearchEngine>,
        q_vec: &[f32; crate::semantic::EMBED_DIM],
        pos_terms: &[String],
        candidates: &[(u32, f32)],
        filter_banter: bool,
    ) -> Vec<Value> {
        let mut hl_terms: Vec<String> = Vec::new();
        let concept_terms = nlp::extract_smart_keywords(pos_terms, &cat.domain_vocab, engine_opt);
        for t in &concept_terms {
            if !hl_terms.contains(t) {
                hl_terms.push(t.clone());
            }
            for syn in nlp::lookup_synonyms(t).into_iter().take(3) {
                let syn_s = syn.to_string();
                if !hl_terms.contains(&syn_s) {
                    hl_terms.push(syn_s);
                }
            }
        }
        for t in pos_terms {
            if t.chars().count() <= 4 && !hl_terms.contains(t) {
                hl_terms.push(t.clone());
            }
        }

        let mut out = Vec::with_capacity(candidates.len());
        for (rank_i, &(book_id, base_sim)) in candidates.iter().enumerate() {
            let Some(&idx) = cat.by_id.get(&book_id) else {
                continue;
            };
            let item = &cat.items[idx];
            let prog = progress_map.get(&item.bid).cloned();
            let mut hits_json = Vec::new();
            let mut final_score = (base_sim as f64) * 100.0;

            // Top-20 页内候选优先抽取含概念词的非吐槽原文段 + 均匀采样段，再经 BGE 精排与 Layer B 核验
            if rank_i < 20
                && let Some(engine) = engine_opt
            {
                let passages =
                    engine.extract_book_keyword_passages(book_id, &hl_terms, 6, filter_banter);
                if !passages.is_empty()
                    && let Ok(ranked) =
                        self.semantic
                            .rerank_and_verify_passages(q_vec, &passages, filter_banter)
                {
                    for &(p_idx, p_sim, flagged) in ranked.iter().take(2) {
                        if flagged && filter_banter {
                            continue;
                        }
                        let p = &passages[p_idx];
                        let snippet = match &p.chapter_title {
                            Some(ch) => format!("【{ch}】{}", p.text),
                            None => p.text.clone(),
                        };
                        hits_json.push(json!({
                            "text": snippet,
                            "seq": hits_json.len(),
                            "hl": hl_terms,
                            "reality": "semantic",
                            "reality_label": format!("剧情·{}", p.reality_kind.label()),
                            "chapter": p.chapter_title,
                        }));
                        if hits_json.len() == 1 {
                            final_score = ((0.55 * base_sim + 0.45 * p_sim) as f64) * 100.0;
                        }
                    }
                }
            }

            if hits_json.is_empty() && !item.meta.intro.is_empty() {
                let hl_lower: Vec<String> =
                    hl_terms.iter().map(|s| s.to_ascii_lowercase()).collect();
                let excerpt = extract_intro_match_excerpt(
                    &item.meta.intro,
                    &item.meta.intro_lower,
                    &hl_lower,
                    filter_banter,
                )
                .unwrap_or_else(|| item.meta.intro.chars().take(180).collect());
                hits_json.push(json!({
                    "text": format!("【简介】{excerpt}"),
                    "seq": 0,
                    "hl": hl_terms,
                    "reality": "semantic",
                    "reality_label": "剧情·简介",
                    "chapter": null,
                }));
            }

            out.push(json!({
                "book": self.item_to_book_json(item, prog),
                "score": (final_score * 10.0).round() / 10.0,
                "hits": hits_json,
            }));
        }
        out
    }

    pub fn random_books(&self, count: usize, cls: &[String], h: &str, wc: &str) -> Value {
        let cat = self.catalog.read();
        let progress_map = self.progress.read();
        let cls_set: HashSet<&str> = cls.iter().map(String::as_str).collect();

        let candidates: Vec<&CatalogItem> = cat
            .items
            .iter()
            .filter(|item| {
                (cls_set.is_empty() || cls_set.contains(item.cls.as_str()))
                    && (h.is_empty() || item.h.to_string() == h)
                    && (wc.is_empty() || matches_wc(item.char_count, wc))
            })
            .collect();

        if candidates.is_empty() {
            return json!({ "books": [] });
        }

        // 简单确定性无关依赖的伪随机抽样（基于纳秒种子）
        let mut seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let mut picked_idx = HashSet::new();
        let take_n = count.min(candidates.len());
        let mut books = Vec::with_capacity(take_n);
        let mut tries = 0usize;
        while books.len() < take_n && tries < take_n * 10 + 16 {
            tries += 1;
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let idx = (seed as usize) % candidates.len();
            if picked_idx.insert(idx) {
                let item = candidates[idx];
                let prog = progress_map.get(&item.bid).cloned();
                books.push(self.item_to_book_json(item, prog));
            }
        }
        json!({ "books": books })
    }

    pub fn read_for_reader(
        &self,
        fid: u32,
        encoding: Option<&str>,
    ) -> Result<Arc<ParsedBook>, String> {
        let enc_key = encoding.unwrap_or("").trim().to_ascii_lowercase();
        let path = self
            .resolve_file_path(Some(fid), None)
            .ok_or_else(|| "未找到对应的书籍文件".to_string())?;
        let path = novel_search::manifest::to_long_path(&path);
        let metadata = fs::metadata(&path).map_err(|e| format!("无法读取书籍文件: {e}"))?;
        let modified = metadata.modified().ok();
        // Keep the cache lock while parsing: overlapping requests for one long
        // book must reuse a single parse rather than multiply memory and work.
        let mut cache = self.reader_cache.lock();
        if let Some(entry) = cache.iter().find(|entry| {
            entry.fid == fid
                && entry.encoding == enc_key
                && entry.size == metadata.len()
                && entry.modified == modified
        }) {
            return Ok(Arc::clone(&entry.book));
        }
        let assets_dir = self
            .profile
            .join("readers")
            .join(fid.to_string())
            .join("assets");
        let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            extract_for_reader(&path, Some(&assets_dir), encoding)
        }))
        .map_err(|_| "书籍结构异常，解析已停止；请检查文件是否损坏".to_string())?
        .map_err(|e| format!("无法打开书籍: {e}"))?;
        let arc = Arc::new(parsed);

        cache.retain(|entry| {
            entry.fid != fid
                || (entry.encoding != enc_key
                    && entry.size == metadata.len()
                    && entry.modified == modified)
        });
        if cache.len() >= MAX_READER_CACHE {
            cache.pop_front();
        }
        cache.push_back(CachedReader {
            fid,
            encoding: enc_key,
            size: metadata.len(),
            modified,
            book: Arc::clone(&arc),
        });
        Ok(arc)
    }

    pub fn list_archive(&self, fid: u32) -> Result<Value, String> {
        let path = self
            .resolve_file_path(Some(fid), None)
            .ok_or_else(|| "未找到压缩包文件".to_string())?;
        let members = list_zip_members(&path).map_err(|e| format!("无法读取 ZIP 压缩包: {e}"))?;
        let list: Vec<Value> = members
            .into_iter()
            .map(|m| json!({ "name": m.name, "size": m.size }))
            .collect();
        Ok(json!({ "members": list }))
    }

    pub fn search_reader(
        &self,
        fid: u32,
        query: &str,
        offset: usize,
        limit: usize,
        encoding: Option<&str>,
    ) -> Result<Value, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(json!({"results": [], "total": 0}));
        }
        let book = self.read_for_reader(fid, encoding)?;
        let pattern = regex::RegexBuilder::new(&regex::escape(query))
            .case_insensitive(true)
            .build()
            .map_err(|e| e.to_string())?;
        let mut total = 0usize;
        let mut results = Vec::new();
        let mut text = String::new();
        let mut starts = Vec::with_capacity(book.sections.len());
        for (section, chapter) in book.sections.iter().enumerate() {
            if section > 0 && !chapter.continues_previous {
                text.push('\n');
            }
            starts.push(text.len());
            text.push_str(&chapter.text);
        }
        for hit in pattern.find_iter(&text) {
            if total >= offset && results.len() < limit.min(100) {
                let section = starts
                    .partition_point(|&start| start <= hit.start())
                    .saturating_sub(1);
                let chapter = &book.sections[section];
                let local = hit.start() - starts[section];
                let end = hit.end().min(starts[section] + chapter.text.len());
                let local_query = &text[hit.start()..end];
                let local_pattern = regex::RegexBuilder::new(&regex::escape(local_query))
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| e.to_string())?;
                let occurrence = local_pattern.find_iter(&chapter.text[..local]).count();
                let prefix: String = text[..hit.start()]
                    .chars()
                    .rev()
                    .take(35)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let suffix: String = text[hit.end()..].chars().take(65).collect();
                results.push(json!({"section": section, "occurrence": occurrence,
                        "query": local_query, "title": chapter.title, "text": format!("{prefix}{}{suffix}", hit.as_str())}));
            }
            total += 1;
        }
        Ok(json!({"results": results, "total": total}))
    }

    pub fn extract_archive_member(&self, fid: u32, member: &str) -> Result<Value, String> {
        let zip_path = self
            .resolve_file_path(Some(fid), None)
            .ok_or_else(|| "未找到压缩包文件".to_string())?;
        let parent_bid = {
            let catalog = self.catalog.read();
            let idx = catalog.by_id.get(&fid).ok_or("未找到压缩包记录")?;
            catalog.items[*idx].bid.clone()
        };

        let dest_dir = self.profile.join("archives").join(fid.to_string());
        let extracted_path = extract_zip_member(&zip_path, member, &dest_dir)
            .map_err(|e| format!("解压失败: {e}"))?;
        let member_rel = extracted_path
            .strip_prefix(&dest_dir)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        let bid = format!("{parent_bid}:zip:{member_rel}");
        let size = fs::metadata(&extracted_path).map(|m| m.len()).unwrap_or(0);
        let fmt = extracted_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("txt")
            .to_ascii_lowercase();

        let mut files = self.archive_files.write();
        let new_fid = files
            .values()
            .find(|file| file.bid == bid)
            .map(|file| file.fid)
            .unwrap_or_else(|| self.next_archive_fid.fetch_add(1, Ordering::SeqCst) as u32);
        files.insert(
            new_fid,
            ArchiveExtractedFile {
                fid: new_fid,
                bid,
                path: extracted_path,
                display_rel: member_rel,
                format: fmt,
                size,
                parent_bid,
                parent_fid: fid,
            },
        );
        Ok(json!({ "fid": new_fid, "name": member }))
    }

    pub fn get_settings(&self) -> Value {
        self.settings.read().clone()
    }

    pub fn update_settings(&self, patch: &Value) -> Result<Value, String> {
        let mut current = self.settings.write();
        let mut next = current.clone();
        if let (Some(dst), Some(src)) = (next.as_object_mut(), patch.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        if !self.ephemeral {
            save_json_atomic(&self.profile.join("settings.json"), &next, true)?;
        }
        *current = next;
        Ok(current.clone())
    }

    pub fn get_progress(&self, bid: &str) -> Value {
        self.progress
            .read()
            .get(bid)
            .cloned()
            .unwrap_or_else(|| json!({}))
    }

    pub fn progress_for_file(&self, bid: &str, fid: u32) -> Value {
        let mut value = self.get_progress(bid);
        if let Some(obj) = value.as_object_mut()
            && !obj.is_empty()
        {
            obj.insert("fid".into(), json!(fid));
        }
        value
    }

    pub fn save_progress(&self, bid: &str, mut progress_val: Value) -> Result<Value, String> {
        if bid.is_empty() || !progress_val.is_object() {
            return Err("阅读进度缺少书籍编号或格式无效".into());
        }
        if let Some(obj) = progress_val.as_object_mut() {
            obj.insert("updated".into(), json!(iso_timestamp()));
        }
        let archive = self.archive_files.read();
        let archive_member = archive.values().find(|file| file.bid == bid);
        let mut map = self.progress.write();
        if let (Some(incoming), Some(current)) = (
            progress_val.get("_client_revision").and_then(Value::as_u64),
            map.get(bid)
                .and_then(|v| v.get("_client_revision"))
                .and_then(Value::as_u64),
        ) && incoming <= current
        {
            return Ok(map[bid].clone());
        }
        let mut next = map.clone();
        next.insert(bid.to_string(), progress_val.clone());
        if let Some(file) = archive_member {
            let mut parent = progress_val.clone();
            if let Some(obj) = parent.as_object_mut() {
                obj.insert("fid".into(), json!(file.parent_fid));
                obj.insert("archive_member".into(), json!(file.display_rel));
                obj.insert("member_bid".into(), json!(bid));
            }
            let is_newer = match (
                progress_val.get("_client_revision").and_then(Value::as_u64),
                map.get(&file.parent_bid)
                    .and_then(|v| v.get("_client_revision"))
                    .and_then(Value::as_u64),
            ) {
                (Some(incoming), Some(current)) => incoming >= current,
                _ => true,
            };
            if is_newer {
                next.insert(file.parent_bid.clone(), parent);
            }
        }
        let val = serde_json::to_value(&next).map_err(|e| e.to_string())?;
        if !self.ephemeral {
            save_json_atomic(&self.profile.join("progress.json"), &val, true)?;
        }
        *map = next;
        Ok(progress_val)
    }

    pub fn history(&self) -> Value {
        let map = self.progress.read();
        let mut rows: Vec<(String, Value)> = map
            .iter()
            .map(|(bid, v)| {
                let mut obj = v.clone();
                if let Some(m) = obj.as_object_mut() {
                    m.insert("bid".into(), json!(bid));
                }
                let ts = v
                    .get("updated")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (ts, obj)
            })
            .collect();
        rows.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        json!(rows.into_iter().map(|(_, v)| v).collect::<Vec<_>>())
    }

    pub fn get_marks(&self) -> Value {
        if let Some(error) = &self.marks_error {
            return json!({ "error": format!("个人记录读取失败，已保留原文件和备份；修复文件后请重新打开应用：{error}") });
        }
        let mine = self.marks.read().clone();
        json!({
            "mine": mine,
            "agg": { "books": {} },
            "path": self.profile.join("my_marks.json").to_string_lossy(),
            "warning": if self.marks_recovered.load(Ordering::SeqCst) {
                "个人记录主文件不可用，已从备份恢复；原备份会保留。"
            } else { "" },
        })
    }

    pub fn save_marks(&self, incoming: &Value) -> Result<Value, String> {
        if self.ephemeral {
            return Err("阅读模式不保存书库收藏和笔记".into());
        }
        if let Some(error) = &self.marks_error {
            return Err(format!("个人记录尚未恢复，已取消写入并保留原文件：{error}"));
        }
        let mut mine = normalize_marks(incoming.get("mine").unwrap_or(incoming).clone())?;
        let mut guard = self.marks.write();
        let current_rev = guard.get("revision").and_then(Value::as_u64).unwrap_or(0);
        if mine.get("revision").and_then(Value::as_u64).unwrap_or(0) != current_rev {
            return Ok(
                json!({ "ok": false, "conflict": true, "mine": *guard, "revision": current_rev }),
            );
        }
        let next_rev = current_rev
            .checked_add(1)
            .ok_or("个人记录版本号已超出范围")?;
        if let Some(obj) = mine.as_object_mut() {
            obj.insert("revision".into(), json!(next_rev));
            obj.insert("updated".into(), json!(iso_timestamp()));
        }
        save_json_atomic(
            &self.profile.join("my_marks.json"),
            &mine,
            !self.marks_recovered.load(Ordering::SeqCst),
        )?;
        *guard = mine.clone();
        self.marks_recovered.store(false, Ordering::SeqCst);
        Ok(json!({
            "ok": true,
            "revision": next_rev,
            "mine": mine,
        }))
    }

    fn item_to_book_file(&self, item: &CatalogItem) -> Value {
        json!({
            "id": item.book_id,
            "rel": item.rel,
            "bid": item.bid,
            "size": item.file_size,
            "format": item.format,
            "present": 1,
            "state": if item.error.is_empty() { "ok" } else { "error" },
            "error": item.error,
        })
    }

    fn item_to_book_json(&self, item: &CatalogItem, progress: Option<Value>) -> Value {
        json!({
            "bid": item.bid,
            "name": item.name,
            "no": item.book_id,
            "cls": item.cls,
            "cls_name": item.cls_name,
            "h": item.h,
            "h_label": item.h_label,
            "method": item.meta.method,
            "person": item.meta.person,
            "length": if item.char_count >= 100_000 { "长篇" } else if item.char_count > 0 { "短篇" } else { "" },
            "status": item.meta.status,
            "nchar": item.char_count,
            "nchunks": 0,
            "intro": item.meta.intro,
            "review": "",
            "tags": item.meta.tags,
            "xps": item.meta.xps,
            "formats": [item.format],
            "available": true,
            "progress": progress,
        })
    }
}

struct MetadataMatch {
    score: f64,
    matched_title: bool,
    matched_tags: Vec<String>,
    intro_excerpt: Option<String>,
}

/// 字段加权元数据评分：仅匹配书名、标签/XP、简介（过抗否定检查），不再被整合包文件夹名误污染。
fn score_catalog_metadata(
    item: &CatalogItem,
    pos_lower: &[String],
    pos_joined_lower: &str,
    ordered_pairs: &[(usize, usize)],
    title_only: bool,
    filter_banter: bool,
) -> Option<MetadataMatch> {
    if pos_lower.is_empty() {
        return None;
    }

    // 1. 书名匹配（不再用外层分类目录名 `rel_lower` 吞掉正文搜索结果）
    let title_all = pos_lower.iter().all(|t| item.name_lower.contains(t));
    if title_all {
        if !ordered_pairs.is_empty()
            && !ordered_pairs_hold_in_text(&item.name_lower, pos_lower, ordered_pairs)
        {
            // 若用户要求顺序约束，书名未满足顺序时继续检查简介或交由正文处理
        } else {
            let score = if item.name_lower == pos_joined_lower {
                220.0
            } else {
                150.0
            };
            let intro_excerpt = if !title_only
                && !item.meta.intro.is_empty()
                && pos_lower.iter().any(|t| {
                    intro_matches_term(&item.meta.intro, &item.meta.intro_lower, t, filter_banter)
                }) {
                extract_intro_match_excerpt(
                    &item.meta.intro,
                    &item.meta.intro_lower,
                    pos_lower,
                    filter_banter,
                )
            } else {
                None
            };
            return Some(MetadataMatch {
                score,
                matched_title: true,
                matched_tags: Vec::new(),
                intro_excerpt,
            });
        }
    }

    if title_only || item.meta.is_empty() {
        return None;
    }

    // 2. 综合模式下：联合书名 + 标签/XP + 简介（高纯度多表示层）
    let mut matched_tag = false;
    let mut matched_intro = false;
    let mut matched_title = false;
    let mut matched_tags: Vec<String> = Vec::new();

    for term in pos_lower {
        let in_title = item.name_lower.contains(term);
        let mut in_tag = false;
        for raw_tag in item.meta.tags.iter().chain(item.meta.xps.iter()) {
            let tl = raw_tag.to_ascii_lowercase();
            if tl == *term || tl.contains(term) {
                in_tag = true;
                if !matched_tags.contains(raw_tag) && matched_tags.len() < 6 {
                    matched_tags.push(raw_tag.clone());
                }
            }
        }
        if !in_tag {
            in_tag = item
                .meta
                .tags_lower
                .iter()
                .any(|t| t == term || t.contains(term));
        }
        let in_intro = intro_matches_term(
            &item.meta.intro,
            &item.meta.intro_lower,
            term,
            filter_banter,
        );

        if !(in_title || in_tag || in_intro) {
            return None;
        }
        matched_title |= in_title;
        matched_tag |= in_tag;
        matched_intro |= in_intro;
    }

    // 若用户显式指定顺序 `A >> B`，元数据命中必须由简介按序佐证，否则交由正文顺序精扫
    if !ordered_pairs.is_empty()
        && !(matched_intro
            && ordered_pairs_hold_in_text(&item.meta.intro_lower, pos_lower, ordered_pairs))
    {
        return None;
    }

    let mut score = 0.0;
    if matched_title {
        score += 40.0;
    }
    if matched_tag {
        score += 110.0;
    }
    if matched_intro {
        score += 95.0;
    }
    let intro_excerpt = if matched_intro && !item.meta.intro.is_empty() {
        extract_intro_match_excerpt(
            &item.meta.intro,
            &item.meta.intro_lower,
            pos_lower,
            filter_banter,
        )
    } else {
        None
    };
    Some(MetadataMatch {
        score,
        matched_title,
        matched_tags,
        intro_excerpt,
    })
}

fn ordered_pairs_hold_in_text(
    text_lower: &str,
    terms_lower: &[String],
    ordered_pairs: &[(usize, usize)],
) -> bool {
    ordered_pairs.iter().all(|&(a, b)| {
        let Some(first_a) = text_lower.find(&terms_lower[a]) else {
            return false;
        };
        let Some(last_b) = text_lower.rfind(&terms_lower[b]) else {
            return false;
        };
        first_a < last_b
    })
}

fn build_semantic_bindings(
    cat: &CatalogState,
    manifest_books: &[BookMeta],
) -> (Vec<Option<u32>>, HashMap<u32, u32>) {
    let max_row = cat
        .items
        .iter()
        .filter_map(|it| it.meta.jsonl_row)
        .max()
        .map(|m| m + 1)
        .unwrap_or(0);
    let mut row_map = vec![None; max_row];
    for item in &cat.items {
        if let Some(row) = item.meta.jsonl_row {
            row_map[row] = Some(item.book_id);
        }
    }
    let stable_map: HashMap<u32, u32> = manifest_books
        .iter()
        .map(|b| (b.stable_book_id, b.book_id))
        .collect();
    (row_map, stable_map)
}

fn apply_result_sort(results: &mut [Value], sort_mode: &str) {
    match sort_mode {
        "wc_desc" => results.sort_by(|a, b| {
            let ca = a["book"]["nchar"].as_u64().unwrap_or(0);
            let cb = b["book"]["nchar"].as_u64().unwrap_or(0);
            cb.cmp(&ca)
        }),
        "wc_asc" => results.sort_by(|a, b| {
            let ca = a["book"]["nchar"].as_u64().unwrap_or(0);
            let cb = b["book"]["nchar"].as_u64().unwrap_or(0);
            ca.cmp(&cb)
        }),
        "newest" => results.sort_by(|a, b| {
            let na = a["book"]["no"].as_u64().unwrap_or(0);
            let nb = b["book"]["no"].as_u64().unwrap_or(0);
            nb.cmp(&na)
        }),
        _ => {}
    }
}

/// 从书库目录树自动推断分类（剥离单层包装目录，并识别「有H / 无H」二级分类），
/// 同时按需流式挂载现成 `books_app.jsonl` 简介与标签元数据。
fn build_catalog(books: &[BookMeta], library_root: &Path) -> CatalogState {
    let mut state = CatalogState::default();
    if books.is_empty() {
        return state;
    }
    let rich_lookup = MetadataLookup::load_near(library_root);

    // 检查是否所有文件都位于同一个外层包装目录下（例如 `5.0整合包10合一/...`），最多剥离 3 层
    let mut split_paths: Vec<Vec<&str>> = books
        .iter()
        .map(|b| {
            b.relative_path
                .split('/')
                .filter(|s| !s.is_empty())
                .collect()
        })
        .collect();

    for _ in 0..3 {
        let all_nested = split_paths.iter().all(|p| p.len() >= 2);
        if !all_nested {
            break;
        }
        let first = split_paths[0][0];
        if detect_h_flag(first).is_some() {
            break;
        }
        if split_paths.iter().all(|p| p[0] == first) {
            for p in &mut split_paths {
                p.remove(0);
            }
        } else {
            break;
        }
    }

    // 为每本书分配目录分类与有H/无H标记（对「1.xxx .. 10.xxx」使用补零键保证自然数字顺序）
    let mut raw_cat_keys: BTreeMap<String, String> = BTreeMap::new();
    for parts in &split_paths {
        if parts.len() >= 2 && detect_h_flag(parts[0]).is_none() {
            let (key, name) = category_key_and_name(parts[0]);
            raw_cat_keys.entry(key).or_insert(name);
        }
    }

    for (meta, parts) in books.iter().zip(split_paths.iter()) {
        let dir_parts = if parts.len() > 1 {
            &parts[..parts.len() - 1]
        } else {
            &[][..]
        };

        let mut h_flag = 0u8;
        for seg in dir_parts {
            if let Some(h) = detect_h_flag(seg) {
                h_flag = h;
                break;
            }
        }
        let h_label = match h_flag {
            1 => "有 H",
            2 => "无 H",
            _ => "",
        };

        let (cls, cls_name) = if !dir_parts.is_empty() && detect_h_flag(dir_parts[0]).is_none() {
            let (key, fallback_name) = category_key_and_name(dir_parts[0]);
            let name = raw_cat_keys.get(&key).cloned().unwrap_or(fallback_name);
            (key, name)
        } else {
            ("all_local".to_string(), "书库目录".to_string())
        };

        let bid = format!("b{}", meta.stable_book_id);
        let name = clean_book_stem(Path::new(&meta.relative_path));
        let name_lower = name.to_ascii_lowercase();
        let rich = rich_lookup
            .match_book(&meta.relative_path, &name_lower)
            .unwrap_or_default();
        for t in &rich.tags {
            *state.tag_counts.entry(t.clone()).or_insert(0) += 1;
        }
        for x in &rich.xps {
            *state.xp_counts.entry(x.clone()).or_insert(0) += 1;
        }
        let item = CatalogItem {
            book_id: meta.book_id,
            bid: bid.clone(),
            name_lower,
            name,
            rel_lower: meta.relative_path.to_ascii_lowercase(),
            rel: meta.relative_path.clone(),
            cls: cls.clone(),
            cls_name: cls_name.clone(),
            h: h_flag,
            h_label,
            format: meta.format.clone(),
            file_size: meta.file_size,
            char_count: meta.char_count,
            error: meta.error.clone(),
            meta: rich,
        };

        let entry = state
            .cls_counts
            .entry(cls)
            .or_insert_with(|| CategoryCount {
                name: cls_name,
                ..Default::default()
            });
        entry.total += 1;
        if h_flag == 1 {
            entry.youh += 1;
        } else if h_flag == 2 {
            entry.wuh += 1;
        }

        *state.format_counts.entry(meta.format.clone()).or_insert(0) += 1;

        if !meta.error.is_empty() {
            state.failures.push(json!({
                "id": meta.book_id,
                "rel": meta.relative_path,
                "error": meta.error,
            }));
        }

        let idx = state.items.len();
        state.by_bid.insert(bid, idx);
        state.by_id.insert(meta.book_id, idx);
        state.items.push(item);
    }

    let mut all_tags: HashSet<String> = state.tag_counts.keys().cloned().collect();
    all_tags.extend(state.xp_counts.keys().cloned());
    state.domain_vocab = nlp::build_domain_vocab(&all_tags);

    state
}

fn detect_h_flag(segment: &str) -> Option<u8> {
    let lower = segment.to_ascii_lowercase();
    if lower.contains("有h") || lower.contains("有 h") {
        Some(1)
    } else if lower.contains("无h") || lower.contains("无 h") {
        Some(2)
    } else {
        None
    }
}

fn category_key_and_name(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    let num_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    let (sort_prefix, after_num) = if num_len > 0 {
        let rest = &trimmed[num_len..];
        if let Some(stripped) = rest
            .strip_prefix('.')
            .or_else(|| rest.strip_prefix('、'))
            .or_else(|| rest.strip_prefix(' '))
            .or_else(|| rest.strip_prefix('_'))
            .or_else(|| rest.strip_prefix('-'))
        {
            let order: u32 = trimmed[..num_len].parse().unwrap_or(9999);
            (format!("{order:04}:"), stripped)
        } else {
            ("9999:".to_string(), trimmed)
        }
    } else {
        ("9999:".to_string(), trimmed)
    };
    let key = format!("folder:{sort_prefix}{}", trimmed.to_ascii_lowercase());
    let name = clean_category_display_name(after_num);
    (key, name)
}

fn clean_category_display_name(raw: &str) -> String {
    let mut s = raw.trim();
    for prefix in ["TSF+", "TSF＋", "tsf+", "tsf＋", "TSF", "tsf"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start_matches([' ', '+', '＋', '.', '_', '-']);
            break;
        }
    }
    for marker in ["整合包", "(密码", "（密码", "[密码", "【密码"] {
        if let Some(idx) = s.find(marker) {
            s = &s[..idx];
        }
    }
    let s = s.trim_end_matches("5.0").trim_end_matches("4.0");
    let cleaned = s.trim_matches([' ', '.', '、', '_', '-']);
    if cleaned.is_empty() {
        raw.to_string()
    } else {
        cleaned.to_string()
    }
}

fn matches_wc(chars: u32, wc: &str) -> bool {
    match wc {
        "lt3" => chars < 30_000,
        "3to30" => (30_000..300_000).contains(&chars),
        "30to100" => (300_000..1_000_000).contains(&chars),
        "gt100" => chars >= 1_000_000,
        _ => true,
    }
}

fn default_marks() -> Value {
    let uid = format!(
        "u{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1)
    );
    json!({
        "v": 2,
        "uid": uid,
        "nick": "",
        "revision": 0,
        "books": {},
        "comments": [],
        "replies": [],
        "liked": [],
    })
}

fn load_json_file(path: &Path) -> Option<Value> {
    read_json_object(path).or_else(|| read_json_object(&path.with_extension("json.bak")))
}

fn read_json_object(path: &Path) -> Option<Value> {
    let raw = fs::read(path).ok()?;
    let slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let value: Value = serde_json::from_slice(slice).ok()?;
    value.is_object().then_some(value)
}

fn normalize_marks(mut value: Value) -> Result<Value, String> {
    let obj = value.as_object_mut().ok_or("个人记录必须是 JSON 对象")?;
    for (key, fallback) in default_marks().as_object().expect("default marks object") {
        obj.entry(key.clone()).or_insert_with(|| fallback.clone());
    }
    if !obj["books"].is_object()
        || ["comments", "replies", "liked"]
            .iter()
            .any(|key| !obj[*key].is_array())
        || !obj["uid"].is_string()
        || !obj["nick"].is_string()
        || obj["revision"].as_u64().is_none()
    {
        return Err("个人记录字段格式无效".into());
    }
    Ok(value)
}

fn load_marks_file(path: &Path) -> Result<Option<Value>, String> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}：{error}", path.display())),
    };
    let raw = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let value = serde_json::from_slice(raw).map_err(|e| format!("{}：{e}", path.display()))?;
    normalize_marks(value).map(Some)
}

fn save_json_atomic(path: &Path, val: &Value, keep_backup: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(val).map_err(|e| e.to_string())?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err("个人记录超过 10 MiB 上限，已取消保存".into());
    }
    if path.exists()
        && read_json_object(path).is_none()
        && read_json_object(&path.with_extension("json.bak")).is_none()
    {
        return Err(format!(
            "{} 无法读取且没有有效备份，已保留原件并取消覆盖",
            path.display()
        ));
    }
    if keep_backup && path.exists() && read_json_object(path).is_some() {
        let bak = path.with_extension("json.bak");
        fs::copy(path, bak).map_err(|e| format!("无法保留个人记录备份：{e}"))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

fn iso_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn make_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qingjian_test_{name}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn wait_ready(lib: &AppLibrary) {
        for _ in 0..200 {
            if !lib.scanning.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("library startup timed out");
    }

    #[test]
    fn dropped_books_are_read_without_scanning_or_saving_personal_data() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = source.path().join("拖入的小说 & 空格.txt");
        let text = "第一章 初见\n书页在风中轻轻翻动。\n第二章 重逢\n又见故人。";
        fs::write(&path, text).unwrap();
        fs::write(source.path().join("不应被读入.txt"), "旁边的书").unwrap();
        let lib = AppLibrary::start_reader(scratch.path().into());
        assert_eq!(lib.find(&json!({}))["total"], 0);
        let status = lib.progress_status();
        for flag in ["scanning", "indexing_files", "indexing", "indexing_vectors"] {
            assert_eq!(status[flag], false);
        }
        assert!(lib.trigger_sync().is_err());
        let book = lib.open_reader_file(&path).unwrap()["book"].clone();
        let fid = book["desktop_files"][0]["id"].as_u64().unwrap() as u32;
        let bid = book["bid"].as_str().unwrap();
        assert!(
            lib.read_for_reader(fid, None)
                .unwrap()
                .sections
                .iter()
                .any(|s| s.text.contains("故人"))
        );
        assert_eq!(
            lib.search_reader(fid, "故人", 0, 10, None).unwrap()["total"],
            1
        );
        lib.save_progress(bid, json!({"fid":fid,"page":4,"bookmarks":[{"page":2}]}))
            .unwrap();
        lib.update_settings(&json!({"reader":{"fontSize":24}}))
            .unwrap();
        assert_eq!(lib.get_progress(bid)["page"], 4);
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 0);
        assert!(!source.path().join("青简数据").exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(lib.open_reader_file(source.path()).is_err());
        assert!(
            lib.open_reader_file(&source.path().join("missing.txt"))
                .is_err()
        );
        fs::write(source.path().join("程序.exe"), "bad").unwrap();
        assert!(
            lib.open_reader_file(&source.path().join("程序.exe"))
                .is_err()
        );
        drop(lib);
        let reopened = AppLibrary::start_reader(scratch.path().into());
        assert_eq!(reopened.find(&json!({}))["total"], 0);
        assert_eq!(reopened.get_progress(bid), json!({}));
        assert_eq!(reopened.get_settings(), json!({"reader":{}}));
    }

    #[test]
    fn reader_cache_refreshes_changed_files_and_does_not_serve_deleted_files() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = source.path().join("变更.txt");
        fs::write(&path, "第一章\n旧的内容。").unwrap();
        let lib = AppLibrary::start_reader(scratch.path().into());
        let book = lib.open_reader_file(&path).unwrap()["book"].clone();
        let fid = book["desktop_files"][0]["id"].as_u64().unwrap() as u32;
        assert!(
            lib.read_for_reader(fid, None).unwrap().sections[0]
                .text
                .contains("旧的内容")
        );
        fs::write(&path, "第一章\n修改后的新内容，应该立即读到。").unwrap();
        assert!(
            lib.read_for_reader(fid, None).unwrap().sections[0]
                .text
                .contains("修改后的新内容")
        );
        fs::remove_file(&path).unwrap();
        assert!(lib.read_for_reader(fid, None).is_err());
    }

    #[test]
    fn reader_opens_a_valid_windows_path_longer_than_260_characters() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let mut folder = source.path().to_path_buf();
        for _ in 0..4 {
            folder = folder.join("中文 & 长目录".repeat(8));
        }
        fs::create_dir_all(novel_search::manifest::to_long_path(&folder)).unwrap();
        let path = folder.join("长路径书籍.txt");
        fs::write(
            novel_search::manifest::to_long_path(&path),
            "第一章\n长路径仍能正常读取正文。",
        )
        .unwrap();
        let lib = AppLibrary::start_reader(scratch.path().into());
        let fid = lib.open_reader_file(&path).unwrap()["book"]["desktop_files"][0]["id"]
            .as_u64()
            .unwrap() as u32;
        assert!(
            lib.read_for_reader(fid, None).unwrap().sections[0]
                .text
                .contains("长路径仍能正常读取正文")
        );
    }

    #[test]
    fn damaged_postings_report_a_search_error_instead_of_zero_matches() {
        let source = tempfile::Builder::new()
            .prefix("qingjian_search_")
            .tempdir()
            .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        fs::write(
            source.path().join("小说.txt"),
            "第一章 起点\n主角前往青山修炼。",
        )
        .unwrap();
        let lib = AppLibrary::start(source.path().into(), scratch.path().into());
        wait_ready(&lib);
        assert_eq!(lib.find(&json!({"q":"青山","scope":"body"}))["total"], 1);
        let postings = lib.index_dir.join(novel_search::POSTINGS_FILE);
        let bytes = fs::metadata(&postings).unwrap().len() as usize;
        drop(lib);
        fs::write(&postings, vec![0u8; bytes]).unwrap();
        let lib = AppLibrary::start(source.path().into(), scratch.path().into());
        wait_ready(&lib);
        let result = lib.find(&json!({"q":"青山","scope":"body"}));
        assert!(result["error"].as_str().is_some(), "{result}");
    }

    #[test]
    fn simultaneous_reader_requests_share_one_parsed_long_book() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = source.path().join("长书.txt");
        fs::write(&path, "长段落正文🌙".repeat(60_000)).unwrap();
        let lib = AppLibrary::start_reader(scratch.path().into());
        let fid = lib.open_reader_file(&path).unwrap()["book"]["desktop_files"][0]["id"]
            .as_u64()
            .unwrap() as u32;
        let gate = Arc::new(std::sync::Barrier::new(2));
        let requests: Vec<_> = (0..2)
            .map(|_| {
                let lib = Arc::clone(&lib);
                let gate = Arc::clone(&gate);
                std::thread::spawn(move || {
                    gate.wait();
                    lib.read_for_reader(fid, None).unwrap()
                })
            })
            .collect();
        let books: Vec<_> = requests.into_iter().map(|r| r.join().unwrap()).collect();
        assert!(Arc::ptr_eq(&books[0], &books[1]));
    }

    #[test]
    fn reader_find_crosses_artificial_splits_and_preserves_real_paragraph_breaks() {
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let lib = AppLibrary::start_reader(scratch.path().into());
        let path = source.path().join("边界.txt");
        fs::write(
            &path,
            format!("赤{}赤月{}", "甲".repeat(44_998), "乙".repeat(20)),
        )
        .unwrap();
        let fid = lib.open_reader_file(&path).unwrap()["book"]["desktop_files"][0]["id"]
            .as_u64()
            .unwrap() as u32;
        let found = lib.search_reader(fid, "赤月", 0, 10, None).unwrap();
        assert_eq!(found["total"], 1);
        assert_eq!(found["results"][0]["section"], 0);
        assert_eq!(found["results"][0]["query"], "赤");
        assert_eq!(found["results"][0]["occurrence"], 1);
        fs::write(&path, format!("{}\n赤\n月", "甲".repeat(45_000))).unwrap();
        assert_eq!(
            lib.search_reader(fid, "赤月", 0, 10, None).unwrap()["total"],
            0
        );
    }

    #[test]
    fn dropped_archive_extracts_only_into_the_disposable_session() {
        use std::io::Write;
        let source = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let scratch_path = scratch.path().to_path_buf();
        let path = source.path().join("临时合集.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        zip.start_file("合集/小说.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all("第一章\n只在这一次阅读中打开。".as_bytes())
            .unwrap();
        zip.finish().unwrap();
        let lib = AppLibrary::start_reader(scratch_path.clone());
        let book = lib.open_reader_file(&path).unwrap()["book"].clone();
        let fid = book["desktop_files"][0]["id"].as_u64().unwrap() as u32;
        assert_eq!(
            lib.list_archive(fid).unwrap()["members"][0]["name"],
            "合集/小说.txt"
        );
        let member = lib.extract_archive_member(fid, "合集/小说.txt").unwrap()["fid"]
            .as_u64()
            .unwrap() as u32;
        assert!(
            lib.resolve_file_path(Some(member), None)
                .unwrap()
                .starts_with(&scratch_path)
        );
        assert!(
            lib.read_for_reader(member, None).unwrap().sections[0]
                .text
                .contains("这一次阅读")
        );
        let info = lib.file_info(member).unwrap();
        lib.save_progress(
            info["bid"].as_str().unwrap(),
            json!({"fid":member,"page":3}),
        )
        .unwrap();
        assert!(!scratch_path.join("progress.json").exists());
        drop(lib);
        scratch.close().unwrap();
        assert!(!scratch_path.exists());
        assert_eq!(fs::read_dir(source.path()).unwrap().count(), 1);
    }

    #[test]
    fn end_to_end_library_catalog_search_reader_and_zero_rescan() {
        let root = make_temp_dir("e2e");
        let profile = root.join("青简数据");

        // Wrapper directory + three categories + 有H/无H + numeric 10 ordering
        let cat_a_noh = root
            .join("合集总目录")
            .join("1.TSF+武侠古风5.0整合包(密码_TSF5)")
            .join("无H");
        let cat_a_h = root
            .join("合集总目录")
            .join("1.TSF+武侠古风5.0整合包(密码_TSF5)")
            .join("有H");
        let cat_b = root.join("合集总目录").join("10.现代都市(密码_TSF5)");
        fs::create_dir_all(&cat_a_noh).unwrap();
        fs::create_dir_all(&cat_a_h).unwrap();
        fs::create_dir_all(&cat_b).unwrap();

        fs::write(
            cat_a_noh.join("雪山飞狐.txt"),
            "第一章 沧州客栈\n胡斐在风雪中拔出冷月宝刀，斩断了黑夜中的阴谋。\n\n第二章 苗家剑法\n漫天大雪里传来清脆的剑鸣声。\n",
        )
        .unwrap();
        fs::write(
            cat_a_h.join("红楼夜话.md"),
            "# 楔子\n江南烟雨楼中藏着一段尘封往事与禁忌密信。\n",
        )
        .unwrap();
        fs::write(
            cat_b.join("星海漫游.txt"),
            "序章\n轨道电梯穿过平流层，飞船正驶向木卫二的冰下海洋。\n",
        )
        .unwrap();

        // First boot: full index + category inference
        let lib = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib);

        let sum = lib.summary();
        assert_eq!(sum["files"].as_u64(), Some(3));
        assert_eq!(sum["last_sync"]["rescanned"].as_u64(), Some(3));

        let stats = lib.stats();
        assert_eq!(stats["n_books"].as_u64(), Some(3));
        let cls_map = stats["cls_counts"].as_object().expect("cls_counts object");
        let ordered_names: Vec<&str> = cls_map
            .values()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert_eq!(ordered_names, vec!["武侠古风", "现代都市"]);
        assert!(
            cls_map
                .values()
                .any(|c| c["name"] == "武侠古风" && c["youh"] == 1 && c["wuh"] == 1),
            "expected 武侠古风 with 1 有H and 1 无H, got {cls_map:?}"
        );
        assert!(
            cls_map
                .values()
                .any(|c| c["name"] == "现代都市" && c["total"] == 1),
            "expected 现代都市 with 1 book, got {cls_map:?}"
        );

        // Full-text search in body
        let res = lib.find(&json!({ "q": "冷月宝刀", "scope": "body" }));
        assert_eq!(res["total"].as_u64(), Some(1));
        let hit_book = &res["results"][0]["book"];
        assert_eq!(hit_book["name"].as_str(), Some("雪山飞狐"));
        let bid = hit_book["bid"].as_str().unwrap().to_string();
        let detail = lib.book_detail(&bid).expect("book detail");
        let fid = detail["book"]["desktop_files"][0]["id"].as_u64().unwrap() as u32;

        // Exclude term filtering
        let res_excl = lib.find(&json!({ "q": "飞船 -轨道电梯", "scope": "all" }));
        assert_eq!(res_excl["total"].as_u64(), Some(0));

        // Format filter (markdown)
        let res_fmt = lib.find(&json!({ "format": "md" }));
        assert_eq!(res_fmt["total"].as_u64(), Some(1));
        assert_eq!(
            res_fmt["results"][0]["book"]["name"].as_str(),
            Some("红楼夜话")
        );

        // Reader parsing with sentence spans
        let parsed = lib
            .read_for_reader(fid, None)
            .expect("parse txt for reader");
        assert!(parsed.sections.len() >= 2);
        assert!(parsed.sections[0].html.contains("data-s=\""));

        // Progress & marks persistence
        lib.save_progress(&bid, json!({ "fid": fid, "sec": 1, "pct": 0.5 }))
            .expect("save progress");
        let marks = lib
            .save_marks(&json!({ "books": { bid: { "fav": true } } }))
            .expect("save marks");
        assert_eq!(marks["revision"].as_u64(), Some(1));

        // Drop first instance and restart: must zero-rescan!
        drop(lib);
        let lib2 = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib2);
        let sum2 = lib2.summary();
        assert_eq!(sum2["files"].as_u64(), Some(3));
        assert_eq!(sum2["last_sync"]["rescanned"].as_u64(), Some(0));
        assert_eq!(sum2["last_sync"]["false_modified"].as_u64(), Some(0));

        drop(lib2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_marks_return_conflict_and_can_be_merged_without_loss() {
        let root = make_temp_dir("marks_revision");
        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);
        let base = lib.get_marks()["mine"].clone();
        let mut first = base.clone();
        first["books"]["b0"] = json!({"like": true, "name": "甲", "ts": "1"});
        first["comments"] = json!([{"cid": "c1", "bid": "b0", "text": "保留评论"}]);
        assert_eq!(
            lib.save_marks(&json!({"mine": first})).unwrap()["revision"],
            1
        );
        let mut stale = base;
        stale["books"]["b1"] = json!({"like": true, "name": "乙", "ts": "2"});
        let conflict = lib.save_marks(&json!({"mine": stale})).unwrap();
        assert_eq!(conflict["conflict"], true);
        assert_eq!(conflict["mine"]["books"]["b0"]["like"], true);
        let mut merged = conflict["mine"].clone();
        merged["books"]["b1"] = json!({"like": true, "name": "乙", "ts": "2"});
        assert_eq!(
            lib.save_marks(&json!({"mine": merged})).unwrap()["revision"],
            2
        );
        let stored = lib.get_marks();
        assert_eq!(stored["mine"]["books"].as_object().unwrap().len(), 2);
        assert_eq!(stored["mine"]["comments"][0]["text"], "保留评论");
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_marks_recover_from_backup_without_overwriting_it() {
        let root = make_temp_dir("marks_recovery");
        let profile = root.join("青简数据");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("my_marks.json"), "{broken").unwrap();
        let mut healthy = default_marks();
        healthy["revision"] = json!(7);
        healthy["books"]["b0"] = json!({"like": true, "name": "原收藏", "ts": "1"});
        let backup = serde_json::to_vec(&healthy).unwrap();
        fs::write(profile.join("my_marks.json.bak"), &backup).unwrap();
        let lib = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib);
        assert_eq!(lib.get_marks()["mine"]["books"]["b0"]["like"], true);
        assert!(!lib.get_marks()["warning"].as_str().unwrap().is_empty());
        assert_eq!(
            lib.save_marks(&json!({"mine": healthy})).unwrap()["revision"],
            8
        );
        assert_eq!(fs::read(profile.join("my_marks.json.bak")).unwrap(), backup);
        assert_eq!(
            load_marks_file(&profile.join("my_marks.json"))
                .unwrap()
                .unwrap()["revision"],
            8
        );
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unrecoverable_marks_fail_clearly_and_preserve_both_files() {
        let root = make_temp_dir("marks_block_write");
        let profile = root.join("青简数据");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("my_marks.json"), "{broken primary").unwrap();
        fs::write(profile.join("my_marks.json.bak"), "{broken backup").unwrap();
        let lib = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib);
        assert!(lib.get_marks()["error"].is_string());
        assert!(lib.save_marks(&json!({"mine": default_marks()})).is_err());
        assert_eq!(
            fs::read_to_string(profile.join("my_marks.json")).unwrap(),
            "{broken primary"
        );
        assert_eq!(
            fs::read_to_string(profile.join("my_marks.json.bak")).unwrap(),
            "{broken backup"
        );
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn modified_book_keeps_favorites_comments_progress_and_fresh_reader() {
        let root = make_temp_dir("stable_book");
        let profile = root.join("青简数据");
        let path = root.join("修仙记.txt");
        fs::write(&path, "第一章 起点\n主角在青山开始修炼。\n").unwrap();
        let lib = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib);
        let book = lib.find(&json!({"q": ""}))["results"][0]["book"].clone();
        let bid = book["bid"].as_str().unwrap();
        let old_detail = lib.book_detail(bid).unwrap();
        let old_fid = old_detail["book"]["desktop_files"][0]["id"]
            .as_u64()
            .unwrap() as u32;
        lib.read_for_reader(old_fid, None).unwrap();
        let mut mine = lib.get_marks()["mine"].clone();
        mine["books"][bid] = json!({"like": true, "name": "修仙记", "ts": "1"});
        mine["comments"] = json!([{"cid": "c1", "bid": bid, "text": "笔记"}]);
        lib.save_marks(&json!({"mine": mine})).unwrap();
        lib.save_progress(
            bid,
            json!({"fid": old_fid, "page": 8, "bookmarks": [{"page": 3}]}),
        )
        .unwrap();
        fs::write(
            &path,
            "第一章 起点\n主角在青山开始修炼。\n第二章 新章节\n主角到山外开始新的历练。\n",
        )
        .unwrap();
        assert_eq!(lib.trigger_sync().unwrap()["modified_books"], 1);
        assert_eq!(lib.find(&json!({"view": "favorites"}))["total"], 1);
        assert_eq!(lib.find(&json!({"view": "recent"}))["total"], 1);
        assert_eq!(lib.get_marks()["mine"]["comments"][0]["bid"], bid);
        let detail = lib.book_detail(bid).unwrap();
        let new_fid = detail["book"]["desktop_files"][0]["id"].as_u64().unwrap() as u32;
        assert_ne!(new_fid, old_fid);
        assert_eq!(detail["book"]["progress"]["fid"], new_fid);
        assert_eq!(detail["book"]["progress"]["page"], 8);
        assert!(
            lib.read_for_reader(new_fid, None)
                .unwrap()
                .sections
                .iter()
                .any(|s| s.text.contains("新的历练"))
        );
        drop(lib);
        let reopened = AppLibrary::start(root.clone(), profile);
        wait_ready(&reopened);
        assert!(reopened.book_detail(bid).is_some());
        assert_eq!(reopened.find(&json!({"view": "favorites"}))["total"], 1);
        assert_eq!(reopened.get_progress(bid)["bookmarks"][0]["page"], 3);
        drop(reopened);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn archive_members_keep_separate_progress_across_reopen_and_restart() {
        use std::io::Write;
        let root = make_temp_dir("archive_progress");
        let profile = root.join("青简数据");
        let mut zip = zip::ZipWriter::new(fs::File::create(root.join("合集.zip")).unwrap());
        for member in ["第一部.txt", "第二部.txt"] {
            zip.start_file(member, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all("第一章 出发\n这是压缩包内的一部修仙小说。\n".as_bytes())
                .unwrap();
        }
        zip.finish().unwrap();
        let lib = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib);
        let book = lib.find(&json!({"q": ""}))["results"][0]["book"].clone();
        let parent_bid = book["bid"].as_str().unwrap();
        let fid = lib.book_detail(parent_bid).unwrap()["book"]["desktop_files"][0]["id"]
            .as_u64()
            .unwrap() as u32;
        let first = lib.extract_archive_member(fid, "第一部.txt").unwrap()["fid"]
            .as_u64()
            .unwrap() as u32;
        let first_bid = lib.file_info(first).unwrap()["bid"]
            .as_str()
            .unwrap()
            .to_string();
        lib.save_progress(
            &first_bid,
            json!({"fid": first, "page": 12, "bookmarks": [{"page": 5}]}),
        )
        .unwrap();
        let repeated = lib.extract_archive_member(fid, "第一部.txt").unwrap();
        assert_eq!(repeated["fid"], first);
        let second = lib.extract_archive_member(fid, "第二部.txt").unwrap()["fid"]
            .as_u64()
            .unwrap() as u32;
        let second_bid = lib.file_info(second).unwrap()["bid"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(first_bid, second_bid);
        lib.save_progress(&second_bid, json!({"fid": second, "page": 2}))
            .unwrap();
        assert_eq!(lib.get_progress(&first_bid)["page"], 12);
        assert_eq!(lib.get_progress(parent_bid)["archive_member"], "第二部.txt");
        drop(lib);
        let reopened = AppLibrary::start(root.clone(), profile);
        wait_ready(&reopened);
        reopened.extract_archive_member(fid, "第二部.txt").unwrap();
        let new_fid = reopened.extract_archive_member(fid, "第一部.txt").unwrap()["fid"]
            .as_u64()
            .unwrap() as u32;
        assert_ne!(new_fid, first);
        assert_eq!(reopened.file_info(new_fid).unwrap()["bid"], first_bid);
        let progress = reopened.progress_for_file(&first_bid, new_fid);
        assert_eq!(progress["fid"], new_fid);
        assert_eq!(progress["page"], 12);
        assert_eq!(progress["bookmarks"][0]["page"], 5);
        assert_eq!(reopened.get_progress(&second_bid)["page"], 2);
        drop(reopened);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn late_progress_write_cannot_roll_back_a_newer_position() {
        let root = make_temp_dir("progress_order");
        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);
        lib.save_progress("b0", json!({"page": 9, "_client_revision": 200}))
            .unwrap();
        let returned = lib
            .save_progress("b0", json!({"page": 2, "_client_revision": 100}))
            .unwrap();
        assert_eq!(returned["page"], 9);
        assert_eq!(lib.get_progress("b0")["page"], 9);
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn full_book_find_returns_chapter_locations_and_all_result_pages() {
        let root = make_temp_dir("reader_find");
        let text = format!(
            "第一章 开始\n{}第二章 后续\n{}",
            "主角带着TaI秘法走进修仙界。\n".repeat(30),
            "他再次发现tai秘法的奥妙。\n".repeat(40)
        );
        fs::write(root.join("查找测试.txt"), text).unwrap();
        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);
        let first = lib.search_reader(0, "tai", 0, 50, None).unwrap();
        let second = lib.search_reader(0, "tai", 50, 50, None).unwrap();
        assert_eq!(first["total"], 70);
        assert_eq!(second["total"], 70);
        assert_eq!(first["results"].as_array().unwrap().len(), 50);
        assert_eq!(second["results"].as_array().unwrap().len(), 20);
        assert_ne!(
            first["results"][49]["occurrence"],
            second["results"][0]["occurrence"]
        );
        assert!(
            second["results"][0]["title"]
                .as_str()
                .unwrap()
                .contains("第二章")
        );
        assert_eq!(lib.search_reader(0, ".*", 0, 50, None).unwrap()["total"], 0);
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn damaged_reading_progress_uses_backup_and_keeps_backup_healthy() {
        let root = make_temp_dir("progress_recovery");
        let profile = root.join("青简数据");
        let lib = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&lib);
        lib.save_progress("b0", json!({"page": 3})).unwrap();
        lib.save_progress("b0", json!({"page": 4})).unwrap();
        let backup = fs::read(profile.join("progress.json.bak")).unwrap();
        drop(lib);
        fs::write(profile.join("progress.json"), "{broken").unwrap();
        let restored = AppLibrary::start(root.clone(), profile.clone());
        wait_ready(&restored);
        assert_eq!(restored.get_progress("b0")["page"], 3);
        restored.save_progress("b0", json!({"page": 5})).unwrap();
        assert_eq!(fs::read(profile.join("progress.json.bak")).unwrap(), backup);
        drop(restored);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn search_page_sizes_and_all_results_keep_filters_and_order_without_a_cap() {
        let root = make_temp_dir("all_results");
        for index in 0..225 {
            let folder = root.join(if index < 150 {
                "类型甲"
            } else {
                "类型乙"
            });
            fs::create_dir_all(&folder).unwrap();
            let name = if index < 137 {
                "银月"
            } else {
                "其他故事"
            };
            fs::write(
                folder.join(format!("{name}_{index:03}.txt")),
                "第一章 开始\n主角参悟银月秘法。\n",
            )
            .unwrap();
        }
        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);
        for (query, scope, expected) in [
            ("", "all", 225),
            ("银月", "all", 225),
            ("银月", "body", 225),
            ("银月", "title", 137),
        ] {
            let all =
                lib.find(&json!({"q":query,"scope":scope,"all_results":true,"size":20,"page":99}));
            assert_eq!(all["total"], expected);
            assert_eq!(all["page"], 1);
            let full = all["results"].as_array().unwrap();
            assert_eq!(full.len(), expected as usize);
            let unique: HashSet<_> = full
                .iter()
                .map(|hit| hit["book"]["bid"].as_str().unwrap())
                .collect();
            assert_eq!(unique.len(), full.len());
            for size in [20, 100] {
                let mut collected = Vec::new();
                for page in 1..=(expected as usize).div_ceil(size) {
                    let chunk = lib.find(&json!({"q":query,"scope":scope,"size":size,"page":page}));
                    collected.extend(chunk["results"].as_array().unwrap().iter().cloned());
                }
                assert_eq!(&collected, full, "{scope} with {size} results per page");
            }
        }
        let filtered =
            lib.find(&json!({"q":"银月","all_results":true,"path":"类型乙","format":"txt"}));
        assert_eq!(filtered["total"], 75);
        assert_eq!(filtered["results"].as_array().unwrap().len(), 75);
        assert_eq!(
            lib.find(&json!({"q":"银月 -秘法","all_results":true}))["total"],
            0
        );
        assert_eq!(
            lib.find(&json!({"q":"不存在","all_results":true}))["results"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn body_exclusions_work_without_positive_terms_and_across_title_body_pages() {
        let root = make_temp_dir("negative_search");
        fs::write(
            root.join("青山.txt"),
            "第一章 开端\n这是一部普通的修仙小说，主角前去青山修炼。\n",
        )
        .unwrap();
        fs::write(
            root.join("青山续篇.txt"),
            "第一章 危机\n主角在青山修炼，却遭遇朋友的背叛。\n",
        )
        .unwrap();
        fs::write(
            root.join("旅程.txt"),
            "第一章 出发\n主角跟随师父前去青山，开启新旅程。\n",
        )
        .unwrap();
        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);
        let only_negative = lib.find(&json!({"q":"-背叛","scope":"all"}));
        assert_eq!(only_negative["total"], 2);
        assert!(
            only_negative["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["book"]["name"] != "青山续篇")
        );
        let first = lib.find(&json!({"q":"青山 -背叛","scope":"all","size":1,"page":1}));
        let second = lib.find(&json!({"q":"青山 -背叛","scope":"all","size":1,"page":2}));
        assert_eq!(first["total"], 2);
        assert_eq!(second["total"], 2);
        assert_eq!(first["results"][0]["book"]["name"], "青山");
        assert_eq!(second["results"][0]["book"]["name"], "旅程");
        assert_eq!(
            lib.find(&json!({"q":"青山 -背叛","scope":"title"}))["total"],
            2
        );
        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn desktop_find_filters_banter_protects_exclusions_and_uses_books_metadata() {
        let root = make_temp_dir("banter_and_meta");
        fs::write(
            root.join("真正背叛.txt"),
            "第一章 伏击\n苏明为了官府赏金亲手出卖了曾救下自己的林默。\n",
        )
        .unwrap();
        fs::write(
            root.join("主角吐槽.txt"),
            "第一章 闲聊\n主角在青山修炼。\n“得了吧，你以为师兄会为了赏金出卖我吗？”他翻了个白眼吐槽道。\n",
        )
        .unwrap();
        fs::write(
            root.join("简介命中.txt"),
            "第一章 日常\n清风拂过庭院，茶香四溢，书生独自读书。\n",
        )
        .unwrap();

        // 旁路 books_app.jsonl 元数据（含简介否定词“无背叛”与正向标签“修仙”）
        let jsonl = [
            json!({
                "name": "主角吐槽",
                "rel_path": "主角吐槽.txt",
                "tags": ["修仙", "日常"],
                "xps": ["轻松"],
                "intro": "轻松日常流修仙文，主角嘴碎爱吐槽，本书无出卖、无背叛、绝不虐主。"
            })
            .to_string(),
            json!({
                "name": "简介命中",
                "rel_path": "简介命中.txt",
                "tags": ["悬疑", "权谋"],
                "xps": ["反转"],
                "intro": "主角在京城查案，卷入一场关于天命玉玺的惊天阴谋。"
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(root.join("books_app.jsonl"), jsonl).unwrap();

        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);

        // 1. 默认过滤吐槽：搜“赏金 出卖”仅命中真正背叛，主角吐槽进入折叠区
        let res = lib.find(&json!({"q":"赏金 出卖","scope":"all"}));
        assert_eq!(res["total"], 1);
        assert_eq!(res["results"][0]["book"]["name"], "真正背叛");
        assert_eq!(res["results"][0]["hits"][0]["reality"], "narration");
        assert_eq!(res["folded_banter_total"], 1);

        // 2. 查看折叠区：能看到“主角吐槽”
        let folded = lib.find(&json!({"q":"赏金 出卖","scope":"all","show_folded":true}));
        assert_eq!(folded["total"], 1);
        assert_eq!(folded["showing_folded_banter"], true);
        assert_eq!(folded["results"][0]["book"]["name"], "主角吐槽");

        // 3. `-出卖` 默认剧情排除不误杀“主角吐槽”（正文仅吐槽、简介写“无出卖”），`--出卖` 严格字面排除则排除两本
        let plot_excl = lib.find(&json!({"q":"-出卖","scope":"all"}));
        assert_eq!(plot_excl["total"], 2);
        assert!(
            plot_excl["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["book"]["name"] == "主角吐槽")
        );
        let strict_excl = lib.find(&json!({"q":"--出卖","scope":"all"}));
        assert_eq!(strict_excl["total"], 1);
        assert_eq!(strict_excl["results"][0]["book"]["name"], "简介命中");

        // 4. 简介与标签字段加权命中（正文未出现“天命玉玺”，简介出现；简介“无背叛”不误命中“背叛”）
        let meta_hit = lib.find(&json!({"q":"天命玉玺","scope":"all"}));
        assert_eq!(meta_hit["total"], 1);
        assert_eq!(meta_hit["results"][0]["book"]["name"], "简介命中");
        assert_eq!(meta_hit["results"][0]["hits"][0]["reality"], "intro");

        // 简介含“无背叛、绝不虐主”不得误命中“主角吐槽”
        let negated_intro = lib.find(&json!({"q":"虐主","scope":"all"}));
        assert_eq!(negated_intro["total"], 0);
        let title_only_betray = lib.find(&json!({"q":"背叛","scope":"all"}));
        assert_eq!(title_only_betray["total"], 1);
        assert_eq!(title_only_betray["results"][0]["book"]["name"], "真正背叛");

        let tags = lib.tags_summary();
        assert!(tags["tags"].as_array().unwrap().len() >= 4);

        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn risk_groups_topics_tags_and_sort_work_with_anti_banter() {
        let root = make_temp_dir("filters_topics_sort");
        fs::write(
            root.join("长篇修仙.txt"),
            format!(
                "第一章 宗门\n主角踏入太一宗门，炼气筑基一路突破金丹。\n{}\n",
                "山间灵气缭绕，弟子们潜心打坐吐纳。\n".repeat(40)
            ),
        )
        .unwrap();
        fs::write(
            root.join("短篇深渊.txt"),
            "第一章 危机\n幽暗水底窜出数条粗壮触手，将小船拖入深渊。\n",
        )
        .unwrap();
        fs::write(
            root.join("日常吐槽.txt"),
            "第一章 校园\n“少看点触手本子吧，脑子里都在想什么！”她翻了个白眼吐槽道。\n少年微笑着合上修仙功法玉简，继续炼气。\n",
        )
        .unwrap();
        let jsonl = [
            json!({"name":"长篇修仙","rel_path":"长篇修仙.txt","tags":["修仙","长篇"],"xps":["轻松"],"intro":"传统宗门修仙故事。"}).to_string(),
            json!({"name":"日常吐槽","rel_path":"日常吐槽.txt","tags":["日常","轻松"],"xps":["甜文"],"intro":"校园日常与轻修仙。"}).to_string(),
        ]
        .join("\n");
        fs::write(root.join("books_app.jsonl"), jsonl).unwrap();

        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);

        // 1. 风险组屏蔽 `monster_tentacle`：屏蔽真触手书，但不误杀仅在吐槽中提触手的“日常吐槽”
        let blocked = lib.find(&json!({"q":"","blocked_groups":["monster_tentacle"]}));
        assert_eq!(blocked["total"], 2);
        assert!(
            blocked["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["book"]["name"] != "短篇深渊")
        );

        // 2. 题材快捷筛选 `xiuxian`
        let topic = lib.find(&json!({"q":"","topic":"xiuxian"}));
        assert_eq!(topic["total"], 2);

        // 3. 标签包含 + 排除
        let tagged = lib.find(&json!({"q":"","tags_inc":["修仙"],"tags_exc":["甜文"]}));
        assert_eq!(tagged["total"], 1);
        assert_eq!(tagged["results"][0]["book"]["name"], "长篇修仙");

        // 4. 字数降序与升序
        let desc = lib.find(&json!({"q":"","sort":"wc_desc"}));
        assert_eq!(desc["results"][0]["book"]["name"], "长篇修仙");
        let asc = lib.find(&json!({"q":"","sort":"wc_asc"}));
        assert_eq!(asc["results"][0]["book"]["name"], "短篇深渊");

        // 5. 无模型目录请求 semantic 时返回明确提示而非崩溃
        let no_model = lib.find(&json!({"q":"修仙突破金丹","scope":"semantic"}));
        assert_eq!(no_model["total"], 0);
        assert!(no_model["semantic_error"].as_str().is_some());

        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn semantic_onnx_paraphrase_plot_search_lazy_loads_and_unloads_cleanly() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let inner = workspace_root.join("完整版5.0搜索工具_(密码_TSF5)");
        let dll_src = inner
            .join("_internal")
            .join("onnxruntime")
            .join("capi")
            .join("onnxruntime.dll");
        let model_snap = inner
            .join("models")
            .join("models--Qdrant--bge-small-zh-v1.5")
            .join("snapshots");
        let model_dir = fs::read_dir(&model_snap)
            .ok()
            .and_then(|mut it| it.find_map(|e| e.ok().map(|x| x.path()).filter(|p| p.is_dir())));
        let Some(model_dir) = model_dir else {
            return;
        };
        if !dll_src.is_file() || !model_dir.join("model_optimized.onnx").is_file() {
            return;
        }

        let root = make_temp_dir("semantic_onnx_e2e");
        // 仅软链接/复制指向模型与 DLL 的语义目录（不读取任何真实书库文件）
        let sem_dir = root.join("semantic");
        fs::create_dir_all(&sem_dir).unwrap();
        let link_or_copy = |src: &Path, dst: &Path| {
            if fs::hard_link(src, dst).is_err() {
                fs::copy(src, dst).unwrap();
            }
        };
        link_or_copy(&dll_src, &sem_dir.join("onnxruntime.dll"));
        link_or_copy(
            &model_dir.join("model_optimized.onnx"),
            &sem_dir.join("model_optimized.onnx"),
        );
        link_or_copy(
            &model_dir.join("tokenizer.json"),
            &sem_dir.join("tokenizer.json"),
        );

        // 3 本纯合成测试书（与查询措辞几乎无重复词，检验跨措辞语义召回）
        fs::write(
            root.join("异世孤旅.txt"),
            "第一章 荒山\n暴雨夜里少年救起一名重伤昏迷的陌生剑客，倾囊相助为他治伤。\n\n第二章 告密\n不料伤愈之后，这名剑客为了领取官府高额悬赏，偷偷向追兵通风报信出卖了恩人。\n",
        )
        .unwrap();
        fs::write(
            root.join("星海舰队.txt"),
            "第一章 跃迁\n星际战舰引擎轰鸣，重装机甲编队穿越小行星带迎击外星虫群舰队。\n",
        )
        .unwrap();
        fs::write(
            root.join("午后咖啡馆.txt"),
            "第一章 闲暇\n午后阳光洒在木质吧台上，女孩慢条斯理地冲泡手冲咖啡，逗着窗台打盹的橘猫。\n",
        )
        .unwrap();

        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);

        // 1. 启动后模型必须保持未加载（0 MB 常驻）
        let st0 = lib.semantic_status();
        assert_eq!(st0["available"], true);
        assert_eq!(st0["loaded"], false);

        // 2. 跨措辞剧情搜索：应自动按需编码本地小书库、加载模型、将“异世孤旅”排第一位并给出非吐槽原文证据
        let res = lib.find(&json!({
            "q": "好心救助陌生人却反被对方为了赏钱告密背叛",
            "scope": "semantic"
        }));
        assert_eq!(res["semantic_used"], true);
        assert!(res["total"].as_u64().unwrap_or(0) >= 1);
        assert_eq!(res["results"][0]["book"]["name"], "异世孤旅");
        assert!(
            !res["results"][0]["hits"].as_array().unwrap().is_empty(),
            "expected verified passage evidence"
        );
        assert_eq!(lib.semantic_status()["loaded"], true);

        // 3. 卸载模型后恢复 0 MB 待机状态，且本地 INT8 缓存已落盘复用
        let unloaded = lib.semantic_unload();
        assert_eq!(unloaded["released"], true);
        assert_eq!(unloaded["loaded"], false);
        assert!(unloaded["disk_bytes"].as_u64().unwrap_or(0) > 0);

        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unified_search_avoids_folder_noise_shows_snippets_and_discovers_portable_assets() {
        let root = make_temp_dir("unified_search_fixes");
        let cat_dir = root.join("1.TSF+修仙玄幻5.0整合包(密码_TSF5)");
        fs::create_dir_all(&cat_dir).unwrap();

        // 书 1：文件夹名含“修仙”，但书名与正文均不含“修仙”（验证目录名不再污染结果）
        fs::write(
            cat_dir.join("日常茶馆.txt"),
            "第一章 晴天\n午后茶馆里客人闲聊，街角飘来桂花糕的甜香。\n",
        )
        .unwrap();

        // 书 2：书名含“青锋”，正文也含“青锋”（验证书名命中时必须附带正文匹配片段）
        fs::write(
            cat_dir.join("青锋剑影.txt"),
            "第一章 出山\n少年抽出青锋长剑，在月下斩断锁链。\n",
        )
        .unwrap();

        // 书 3：同场景命中“校园”与“变身”，且含大写 TSF
        fs::write(
            cat_dir.join("同场景故事.txt"),
            "第一章 开学\n林浅在校园礼堂意外触发 TSF 变身契约。\n",
        )
        .unwrap();

        // 书 4：跨章命中“校园”与“变身”（超过 300 字），且含“强行将他改造成少女身体”
        fs::write(
            cat_dir.join("跨章故事.txt"),
            format!(
                "第一章 校门\n清晨的校园安静空旷。\n{}\n第二章 异变\n神秘阵法强行将他改造成少女身体，彻底完成了变身。\n",
                "走廊尽头的钟表嘀嗒作响，窗外飘落着细雨。".repeat(25)
            ),
        )
        .unwrap();

        // 模拟便携版 `_青简/data/books_app.jsonl` 布局，验证自动发现元数据
        let portable_data = root.join("_青简").join("data");
        fs::create_dir_all(&portable_data).unwrap();
        let jsonl = json!({
            "name": "日常茶馆",
            "rel_path": "1.TSF+修仙玄幻5.0整合包(密码_TSF5)/日常茶馆.txt",
            "tags": ["治愈", "美食"],
            "xps": ["轻松"],
            "intro": format!("{}末尾隐藏彩蛋：掌柜珍藏着一枚玄冰古玉。", "这是一段很长的日常开场白。".repeat(25))
        })
        .to_string();
        fs::write(portable_data.join("books_app.jsonl"), jsonl).unwrap();

        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);

        // 1. 搜“修仙”不能被外层目录名误匹配
        let folder_noise = lib.find(&json!({"q": "修仙", "scope": "all"}));
        assert_eq!(folder_noise["total"], 0);

        // 2. 书名命中必须返回真实正文匹配片段
        let title_hit = lib.find(&json!({"q": "青锋", "scope": "all"}));
        assert_eq!(title_hit["total"], 1);
        let title_snippets = title_hit["results"][0]["hits"].as_array().unwrap();
        assert!(!title_snippets.is_empty());
        assert!(
            title_snippets[0]["text"]
                .as_str()
                .unwrap()
                .contains("青锋长剑")
        );

        // 3. 简介长文后半段命中必须围绕关键词居中截取，不会截丢匹配词
        let intro_tail = lib.find(&json!({"q": "玄冰古玉", "scope": "all"}));
        assert_eq!(intro_tail["total"], 1);
        let intro_text = intro_tail["results"][0]["hits"][0]["text"]
            .as_str()
            .unwrap();
        assert!(intro_text.contains("玄冰古玉"), "excerpt was: {intro_text}");

        // 4. 中文逗号分隔 + 自动全书回退：同场景排第一，跨章排第二，且均显示匹配内容
        let multi = lib.find(&json!({"q": "校园，变身", "scope": "all"}));
        assert_eq!(multi["total"], 2);
        assert_eq!(multi["results"][0]["book"]["name"], "同场景故事");
        assert_eq!(multi["results"][1]["book"]["name"], "跨章故事");
        assert!(!multi["results"][1]["hits"].as_array().unwrap().is_empty());

        // 5. 无引号连续中文短语自动拆词兜底：“强行改造少女身体”能搜到“强行将他改造成少女身体”
        let phrase = lib.find(&json!({"q": "强行改造少女身体", "scope": "all"}));
        assert_eq!(phrase["total"], 1);
        assert_eq!(phrase["results"][0]["book"]["name"], "跨章故事");
        assert!(!phrase["results"][0]["hits"].as_array().unwrap().is_empty());

        // 6. ASCII 大小写无关检索：小写 tsf 命中正文中的大写 TSF
        let ascii_ci = lib.find(&json!({"q": "tsf", "scope": "all"}));
        assert_eq!(ascii_ci["total"], 1);
        assert_eq!(ascii_ci["results"][0]["book"]["name"], "同场景故事");

        drop(lib);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn smart_nlp_handles_synonyms_idf_optional_words_and_unpunctuated_sentences() {
        let root = make_temp_dir("smart_nlp_e2e");

        // 20 本含高频泛词（世界、少女、校园）的常规背景书，用来建立真实 DF/IDF 分布
        for i in 0..20 {
            fs::write(
                root.join(format!("泛词背景_{i:02}.txt")),
                format!(
                    "第一章 日常\n这个世界很大，清晨的校园里走过许多少女，阳光洒在教学楼前（第{i}篇）。\n"
                ),
            )
            .unwrap();
        }

        // 目标书 A：长句无标点核心命中（含 美少女 + 闺蜜 + 倒追[攻略同义词]，故意不含 男生/意外/甜文）
        fs::write(
            root.join("闺蜜倒追物语.txt"),
            "第一章 重逢\n成为美少女后的林浅在世界尽头重新认识了自己，她最好的闺蜜竟然悄悄开始了认真的倒追。\n",
        )
        .unwrap();

        // 目标书 B：同义词真实剧情命中（正文写“催眠”而非“洗脑”）
        fs::write(
            root.join("深层催眠术.txt"),
            "第一章 失控\n黑衣术士发动深层催眠，彻底改写了守卫的记忆与效忠对象。\n",
        )
        .unwrap();

        // 干扰书 C：同义词仅出现在角色吐槽中，抗吐槽必须拦截
        fs::write(
            root.join("吐槽催眠.txt"),
            "第一章 玩笑\n“哈哈得了吧，你以为反派真用催眠术控制我啦？”少年翻着白眼吐槽道。\n",
        )
        .unwrap();

        // 目标书 D：含字面精确“洗脑”的书，必须排在同义词书 B 之前
        fs::write(
            root.join("精准洗脑事件.txt"),
            "第一章 秘术\n邪教长老对俘虏施展了洗脑秘术，令其忘却昔日师门。\n",
        )
        .unwrap();

        // 目标书 E：非词典新造专名（验证 dict.fst PMI/Simpson 紧密度切词）
        fs::write(
            root.join("古玉剑阁.txt"),
            "第一章 潜入\n月黑风高，少年怀揣玄冰与古玉连夜潜入太虚剑阁深处。\n",
        )
        .unwrap();

        let lib = AppLibrary::start(root.clone(), root.join("青简数据"));
        wait_ready(&lib);

        // 1. 关键词同义扩展 + 排序 + 抗吐槽：搜“洗脑”
        //    - “精准洗脑事件”（字面精确）排第一
        //    - “深层催眠术”（近义词“催眠”）排第二，高亮词包含“催眠”且带“近义·”标注
        //    - “吐槽催眠”（仅角色吐槽提“催眠”）必须被过滤！
        let syn_res = lib.find(&json!({"q": "洗脑", "scope": "all"}));
        let syn_rows = syn_res["results"].as_array().unwrap();
        assert_eq!(syn_res["total"], 2, "unexpected syn_res: {syn_res}");
        assert_eq!(syn_rows[0]["book"]["name"], "精准洗脑事件");
        assert_eq!(syn_rows[1]["book"]["name"], "深层催眠术");
        assert!(
            syn_rows[1]["hits"][0]["reality_label"]
                .as_str()
                .unwrap()
                .contains("近义")
        );
        assert!(
            syn_rows[1]["hits"][0]["hl"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "催眠")
        );

        // 2. 一大串无标点长句（含口语虚词 + 同义词 + 缺失次要词）：
        //    “主角本来是个男生后来因为意外变成美少女还被闺蜜攻略了”
        //    应跳过虚词，正确切出 美少女/闺蜜/攻略(≈倒追)，并命中“闺蜜倒追物语”
        let long_res = lib.find(&json!({
            "q": "主角本来是个男生后来因为意外变成美少女还被闺蜜攻略了",
            "scope": "all"
        }));
        assert!(
            long_res["total"].as_u64().unwrap_or(0) >= 1,
            "expected match for long unpunctuated sentence: {long_res}"
        );
        assert_eq!(long_res["results"][0]["book"]["name"], "闺蜜倒追物语");
        assert!(
            !long_res["results"][0]["hits"]
                .as_array()
                .unwrap()
                .is_empty(),
            "long sentence match should display concrete snippet"
        );

        // 3. 多词混放（高频泛词 世界/少女/校园 + 核心稀有词 闺蜜/攻略 + 缺失词 甜文）：
        //    IDF 自动把 闺蜜/攻略 识别为高权核心词、把 世界/少女/校园 降权为可选泛词：
        //    只中核心词的“闺蜜倒追物语”必须排第一，仅中 3 个泛词的 20 本背景书不得误入！
        let quorum_res = lib.find(&json!({
            "q": "世界 少女 校园 闺蜜 攻略 甜文",
            "scope": "all"
        }));
        assert_eq!(
            quorum_res["total"], 1,
            "quorum should reject generic-only books: {quorum_res}"
        );
        assert_eq!(quorum_res["results"][0]["book"]["name"], "闺蜜倒追物语");

        // 4. 非词典新造词无标点长句：靠 dict.fst 双字紧密度识别“玄冰/古玉/太虚/剑阁”
        let pmi_res = lib.find(&json!({
            "q": "主角拿着玄冰古玉潜入太虚剑阁",
            "scope": "all"
        }));
        assert_eq!(pmi_res["total"], 1, "pmi_res: {pmi_res}");
        assert_eq!(pmi_res["results"][0]["book"]["name"], "古玉剑阁");

        drop(lib);
        let _ = fs::remove_dir_all(root);
    }
}
