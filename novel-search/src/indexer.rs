use crate::charset::extract_document_keys;
use crate::format::{
    decode_text_smart, detect_book_format, extract_index_text, BookFormat, TextEncoding,
};
use crate::manifest::{
    atomic_write_bytes, build_book_id_map, compute_content_hash, compute_content_hash_from_slice,
    compute_sample_hash, compute_sample_hash_from_slice, detect_changes, load_manifest,
    save_manifest, scan_library_metadata, temp_path_for, BookMeta, ChangePlan, LibraryManifest,
    PendingIndexBook,
};
use anyhow::{bail, Context, Result};
use fst::{Map as FstMap, MapBuilder, Streamer};
use memmap2::Mmap;
use parking_lot::RwLock;
use rayon::prelude::*;
use roaring::RoaringBitmap;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// 索引目录内的标准文件名常量。
pub const MANIFEST_FILE: &str = "manifest.bin";
pub const DICT_FILE: &str = "dict.fst";
pub const POSTINGS_FILE: &str = "postings.bin";
pub const DELETED_FILE: &str = "deleted.roaring";
pub const DELTA_FILE: &str = "delta.bin";

/// 首次全量建库每批处理的书籍数量（控制峰值内存，同时作为断点续建检查点粒度）。
pub const DEFAULT_BATCH_SIZE: usize = 2_500;

/// 触发 `delta.bin` 与主索引后台紧凑归并（Compaction）的累计变动书籍阈值。
pub const COMPACTION_THRESHOLD: u32 = 1_000;

const DELTA_FRAME_MAGIC: &[u8; 4] = b"NVSB";
const DELTA_FRAME_VERSION: u32 = 1;
const DELTA_FRAME_HEADER_LEN: usize = 4 + 4 + 4 + 4 + 8 + 8;

/// 索引引擎配置项。
#[derive(Debug, Clone)]
pub struct IndexConfig {
    /// 全量/批量构建时每批处理的小说数量（默认 2,500）。
    pub batch_size: usize,
    /// `delta.bin` 累计变动书籍超过此阈值后自动触发归并（默认 1,000）。
    pub compaction_threshold: u32,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            batch_size: DEFAULT_BATCH_SIZE,
            compaction_threshold: COMPACTION_THRESHOLD,
        }
    }
}

/// 每次 `open_or_init` 或 `sync_incremental` 执行后返回的精确统计报告。
#[derive(Debug, Default, Clone)]
pub struct SyncReport {
    /// 目录遍历通过第一级白名单的 `.txt` 文件总数
    pub total_files_seen: usize,
    /// 第二级直接命中的未变化书籍数（零打开、零读字节）
    pub unchanged_books: usize,
    /// 真正执行了全文读取与特征提取的书籍数（新增、修改与索引恢复）
    pub rescanned_books: usize,
    /// 原文件未修改，但缺失索引数据需要恢复的书籍数。
    pub recovered_books: usize,
    /// 真新增书籍数
    pub added_books: usize,
    /// 真修改正文书籍数
    pub modified_books: usize,
    /// 真删除书籍数
    pub deleted_books: usize,
    /// 第三级拦截的假修改书籍数（时间戳变了但指纹未变，零正文重扫）
    pub false_modified_books: usize,
    /// 第三级识别的重命名/移动书籍数（复用原 `book_id`，零正文重扫）
    pub renamed_books: usize,
    /// 本次同步是否执行了主索引构建或紧凑归并（Compaction）
    pub compacted: bool,
    /// 本次同步耗时（毫秒）
    pub elapsed_ms: f64,
}

/// 运行期常驻内存/内存映射的索引状态。
pub(crate) struct IndexState {
    pub manifest: LibraryManifest,
    pub books_by_id: HashMap<u32, BookMeta>,
    pub dict: Option<FstMap<Mmap>>,
    pub postings_mmap: Option<Mmap>,
    pub deleted: RoaringBitmap,
    pub delta: HashMap<u64, RoaringBitmap>,
    pub delta_book_count: u32,
    pub generation: u64,
    pub search_cache: VecDeque<crate::searcher::CachedSearch>,
}

/// 本地小说全文搜索引擎主句柄（线程安全，支持并发查询与防误判增量同步）。
pub struct NovelSearchEngine {
    pub(crate) library_root: PathBuf,
    pub(crate) index_dir: PathBuf,
    pub(crate) config: IndexConfig,
    pub(crate) state: RwLock<IndexState>,
}

/// 打包 `(offset, len)` 为 `dict.fst` 的 64 位值：高 32 位为偏移量，低 32 位为字节长度。
#[inline]
pub(crate) fn pack_posting_ref(offset: u64, len: u64) -> Result<u64> {
    anyhow::ensure!(
        offset <= u32::MAX as u64,
        "postings.bin offset {} exceeds u32::MAX (4 GiB)",
        offset
    );
    anyhow::ensure!(
        len <= u32::MAX as u64,
        "posting bitmap length {} exceeds u32::MAX",
        len
    );
    Ok((offset << 32) | len)
}

/// 解包 `dict.fst` 的 64 位值为 `(offset, len)`。
#[inline]
pub(crate) fn unpack_posting_ref(val: u64) -> (usize, usize) {
    ((val >> 32) as usize, (val & 0xFFFF_FFFF) as usize)
}

impl NovelSearchEngine {
    /// 打开已有索引或首次全量初始化索引（使用默认配置：每批 2,500 本、归并阈值 1,000 本）。
    ///
    /// - 首次打开（无索引文件）：按批次并行建库并支持每批落盘断点续建；
    /// - 后续日常打开：执行 40–60ms 二级元数据快检，无变化时零重扫、零磁盘写入；
    /// - 若上次首次建库中途崩溃：自动跳过已落盘批次，仅续建剩余书籍并生成最终主索引。
    pub fn open_or_init(
        library_root: impl AsRef<Path>,
        index_dir: impl AsRef<Path>,
    ) -> Result<(Self, SyncReport)> {
        Self::open_or_init_with_config(library_root, index_dir, IndexConfig::default())
    }

    /// 使用自定义配置打开或初始化索引引擎。
    pub fn open_or_init_with_config(
        library_root: impl AsRef<Path>,
        index_dir: impl AsRef<Path>,
        mut config: IndexConfig,
    ) -> Result<(Self, SyncReport)> {
        if config.batch_size == 0 {
            config.batch_size = DEFAULT_BATCH_SIZE;
        }
        let library_root = library_root.as_ref().to_path_buf();
        let index_dir = index_dir.as_ref().to_path_buf();
        fs::create_dir_all(&index_dir)
            .with_context(|| format!("failed to create index directory {}", index_dir.display()))?;

        let manifest_path = index_dir.join(MANIFEST_FILE);
        let dict_path = index_dir.join(DICT_FILE);
        let postings_path = index_dir.join(POSTINGS_FILE);
        let deleted_path = index_dir.join(DELETED_FILE);
        let delta_path = index_dir.join(DELTA_FILE);

        recover_base_index(&dict_path, &postings_path)?;
        let manifest = load_manifest(&manifest_path)?;
        let deleted = load_deleted_bitmap(&deleted_path)?;
        let (delta, delta_book_count) = load_delta_frames(&delta_path, manifest.next_book_id)?;

        let has_complete_base = dict_path.exists() && postings_path.exists();
        let (dict, postings_mmap) = if has_complete_base {
            open_base_mmaps(&dict_path, &postings_path)?
        } else {
            (None, None)
        };

        let books_by_id = build_book_id_map(&manifest);
        let engine = Self {
            library_root,
            index_dir,
            config,
            state: RwLock::new(IndexState {
                manifest,
                books_by_id,
                dict,
                postings_mmap,
                deleted,
                delta,
                delta_book_count,
                generation: 0,
                search_cache: VecDeque::new(),
            }),
        };

        let report = if !has_complete_base {
            // 首次全量建库，或从崩溃检查点断点续建并完成主索引落盘
            engine.build_or_resume_full_index(None)?
        } else {
            // 日常打开：仅运行三级防误判增量检测（无变化时零文件读取、零重扫）
            engine.sync_incremental()?
        };

        Ok((engine, report))
    }

    /// 供断点续建测试或受控构建使用：最多执行 `max_batches` 个批次后提前停止，
    /// 已完成的批次已安全落盘为检查点（`manifest.bin` + `delta.bin` + `deleted.roaring`），
    /// 下次调用 `open_or_init` 会自动跳过已入库书籍并仅扫描剩余部分。
    pub fn build_partial_checkpoint(
        library_root: impl AsRef<Path>,
        index_dir: impl AsRef<Path>,
        config: IndexConfig,
        max_batches: usize,
    ) -> Result<SyncReport> {
        let library_root = library_root.as_ref().to_path_buf();
        let index_dir = index_dir.as_ref().to_path_buf();
        fs::create_dir_all(&index_dir)?;

        let manifest = load_manifest(&index_dir.join(MANIFEST_FILE))?;
        let deleted = load_deleted_bitmap(&index_dir.join(DELETED_FILE))?;
        let (delta, delta_book_count) =
            load_delta_frames(&index_dir.join(DELTA_FILE), manifest.next_book_id)?;
        let books_by_id = build_book_id_map(&manifest);

        let engine = Self {
            library_root,
            index_dir,
            config,
            state: RwLock::new(IndexState {
                manifest,
                books_by_id,
                dict: None,
                postings_mmap: None,
                deleted,
                delta,
                delta_book_count,
                generation: 0,
                search_cache: VecDeque::new(),
            }),
        };

        engine.build_or_resume_full_index(Some(max_batches))
    }

    /// 执行一次三级防误判增量同步：
    /// - 无任何变化：0 文件打开、0 重扫、0 写盘；
    /// - 假修改 / 重命名：0 正文重扫，仅更新 `manifest.bin`；
    /// - 真删除：仅追加墓碑到 `deleted.roaring` 与更新 `manifest.bin`；
    /// - 真新增 / 真修改：仅对发生真变化的那几本书提取特征写入 `delta.bin`；
    /// - 当 `delta` 累计变动书籍超过 `compaction_threshold`（默认 1,000）时自动归并主索引。
    pub fn sync_incremental(&self) -> Result<SyncReport> {
        let start = Instant::now();
        let scanned = scan_library_metadata(&self.library_root)?;

        let mut state = self.state.write();
        let plan = detect_changes(&state.manifest, &scanned)?;

        let mut report = SyncReport {
            total_files_seen: scanned.len(),
            unchanged_books: plan.unchanged.len(),
            rescanned_books: 0,
            recovered_books: 0,
            added_books: plan.added.len(),
            modified_books: plan.modified.len(),
            deleted_books: plan.deleted_count,
            false_modified_books: plan.false_modified.len(),
            renamed_books: plan.renamed.len(),
            compacted: false,
            elapsed_ms: 0.0,
        };

        if !plan.has_any_change() {
            report.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            return Ok(report);
        }

        state.generation = state.generation.wrapping_add(1);
        state.search_cache.clear();

        // 1. 合并未变化 + 假修改 + 重命名的书籍元数据
        let mut new_books = Vec::with_capacity(
            plan.unchanged.len()
                + plan.false_modified.len()
                + plan.renamed.len()
                + plan.added.len()
                + plan.modified.len(),
        );
        new_books.extend(plan.unchanged);
        new_books.extend(plan.false_modified);
        new_books.extend(plan.renamed);

        // 2. 将真删除与真修改的旧 book_id 写入墓碑位图
        let tombstones_changed = !plan.tombstone_book_ids.is_empty();
        for old_id in &plan.tombstone_book_ids {
            state.deleted.insert(*old_id);
        }

        // 3. 仅对真新增 / 真修改的书籍执行并行全文特征提取
        let mut pending: Vec<PendingIndexBook> =
            Vec::with_capacity(plan.added.len() + plan.modified.len());
        pending.extend(plan.added);
        pending.extend(plan.modified);

        let previous_books: HashMap<_, _> = state
            .manifest
            .books
            .iter()
            .map(|book| (book.stable_book_id, book.clone()))
            .collect();
        if !pending.is_empty() {
            let batch_size = self.config.batch_size.max(1);
            let mut delta_path = self.index_dir.join(DELTA_FILE);

            for (batch_idx, chunk) in pending.chunks(batch_size).enumerate() {
                let start_book_id = state.manifest.next_book_id;
                let (batch_books, batch_postings) = index_batch_parallel(chunk, start_book_id)?;
                let batch_len = batch_books.len() as u32;
                let end_book_id = start_book_id
                    .checked_add(batch_len)
                    .context("book_id space exhausted")?;
                new_books.extend(batch_books);

                // 将本批增量位图持久化到 delta.bin，并同步到内存常驻 delta
                append_delta_frame(&delta_path, batch_len, end_book_id, &batch_postings)?;
                for (key, bm) in batch_postings {
                    *state.delta.entry(key).or_default() |= bm;
                }
                state.delta_book_count = state.delta_book_count.saturating_add(batch_len);
                state.manifest.next_book_id = end_book_id;
                report.rescanned_books += batch_len as usize;

                // 若处于大批量更新中，及时持久化阶段性清单与墓碑
                if pending.len() > batch_size {
                    state.manifest.books = checkpoint_inventory(
                        &new_books,
                        &pending[((batch_idx + 1) * batch_size).min(pending.len())..],
                        &previous_books,
                    );
                    state.books_by_id = build_book_id_map(&state.manifest);
                    if tombstones_changed {
                        save_deleted_bitmap(&self.index_dir.join(DELETED_FILE), &state.deleted)?;
                    }
                    save_manifest(&self.index_dir.join(MANIFEST_FILE), &state.manifest)?;
                }
                delta_path = self.index_dir.join(DELTA_FILE);
            }
        }

        // 4. 落盘最新 manifest.bin 与 deleted.roaring
        new_books.sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
        state.manifest.books = new_books;
        state.books_by_id = build_book_id_map(&state.manifest);

        if tombstones_changed {
            save_deleted_bitmap(&self.index_dir.join(DELETED_FILE), &state.deleted)?;
        }
        save_manifest(&self.index_dir.join(MANIFEST_FILE), &state.manifest)?;

        // 5. 当 delta 累计变动超过阈值（默认 1,000 本）时触发主索引紧凑归并
        if state.delta_book_count > self.config.compaction_threshold {
            self.compact_locked(&mut state)?;
            report.compacted = true;
        }

        report.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        Ok(report)
    }

    /// 手动触发一次主索引与 `delta.bin` / `deleted.roaring` 的紧凑归并（Compaction）。
    pub fn compact(&self) -> Result<bool> {
        let mut state = self.state.write();
        if state.delta.is_empty() && state.deleted.is_empty() && state.dict.is_some() {
            return Ok(false);
        }
        self.compact_locked(&mut state)?;
        Ok(true)
    }

    /// 返回当前清单的一份克隆快照（用于观测、测试与前端状态展示）。
    pub fn manifest_snapshot(&self) -> LibraryManifest {
        self.state.read().manifest.clone()
    }

    /// 按 `book_id` 获取单本书籍元数据。
    pub fn get_book(&self, book_id: u32) -> Option<BookMeta> {
        self.state.read().books_by_id.get(&book_id).cloned()
    }

    /// 返回当前已删除/作废墓碑位图中的 `BookID` 数量。
    pub fn deleted_count(&self) -> u64 {
        self.state.read().deleted.len()
    }

    /// 返回当前尚未归并的 `delta.bin` 累计变动书籍数。
    pub fn delta_book_count(&self) -> u32 {
        self.state.read().delta_book_count
    }

    /// 书库根目录路径。
    pub fn library_root(&self) -> &Path {
        &self.library_root
    }

    /// 索引目录路径。
    pub fn index_dir(&self) -> &Path {
        &self.index_dir
    }

    /// 首次全量建库或从中断检查点续建。
    fn build_or_resume_full_index(&self, max_batches: Option<usize>) -> Result<SyncReport> {
        let start = Instant::now();
        let scanned = scan_library_metadata(&self.library_root)?;

        let mut state = self.state.write();
        let mut plan: ChangePlan = detect_changes(&state.manifest, &scanned)?;
        // With no usable base pair, only IDs present in the checkpoint delta
        // have reusable postings. Metadata alone cannot establish indexed data.
        let mut covered = RoaringBitmap::new();
        for bitmap in state.delta.values() {
            covered |= bitmap;
        }
        covered -= &state.deleted;
        let disk_by_path: HashMap<_, _> = scanned
            .iter()
            .map(|file| (file.relative_path.as_str(), file))
            .collect();
        let mut recovered = Vec::new();
        for reusable in [
            &mut plan.unchanged,
            &mut plan.false_modified,
            &mut plan.renamed,
        ] {
            let mut retained = Vec::new();
            for meta in std::mem::take(reusable) {
                if covered.contains(meta.book_id) || meta.char_count == 0 || !meta.error.is_empty()
                {
                    retained.push(meta);
                } else {
                    let scanned = disk_by_path[meta.relative_path.as_str()];
                    recovered.push(PendingIndexBook {
                        scanned: scanned.clone(),
                        sample_hash: Some(meta.sample_hash),
                        stable_book_id: Some(meta.stable_book_id),
                    });
                    plan.tombstone_book_ids.push(meta.book_id);
                }
            }
            *reusable = retained;
        }

        let mut report = SyncReport {
            total_files_seen: scanned.len(),
            unchanged_books: plan.unchanged.len(),
            rescanned_books: 0,
            recovered_books: recovered.len(),
            added_books: plan.added.len(),
            modified_books: plan.modified.len(),
            deleted_books: plan.deleted_count,
            false_modified_books: plan.false_modified.len(),
            renamed_books: plan.renamed.len(),
            compacted: false,
            elapsed_ms: 0.0,
        };

        let mut active_books = Vec::with_capacity(
            plan.unchanged.len()
                + plan.false_modified.len()
                + plan.renamed.len()
                + plan.added.len()
                + plan.modified.len(),
        );
        active_books.extend(plan.unchanged);
        active_books.extend(plan.false_modified);
        active_books.extend(plan.renamed);

        for old_id in &plan.tombstone_book_ids {
            state.deleted.insert(*old_id);
        }

        let mut pending: Vec<PendingIndexBook> =
            Vec::with_capacity(plan.added.len() + plan.modified.len());
        pending.extend(plan.added);
        pending.extend(plan.modified);
        pending.extend(recovered);
        let previous_books: HashMap<_, _> = state
            .manifest
            .books
            .iter()
            .map(|book| (book.stable_book_id, book.clone()))
            .collect();

        // 先将可能由上次崩溃检查点恢复出的 delta 合并进有序 BTreeMap，并立即释放旧 HashMap 桶表内存
        let mut accumulated: BTreeMap<u64, RoaringBitmap> = BTreeMap::new();
        for (k, bm) in std::mem::take(&mut state.delta) {
            *accumulated.entry(k).or_default() |= bm;
        }

        let batch_size = self.config.batch_size.max(1);
        let total_batches = pending.chunks(batch_size).len();
        let delta_path = self.index_dir.join(DELTA_FILE);
        let deleted_path = self.index_dir.join(DELETED_FILE);
        let manifest_path = self.index_dir.join(MANIFEST_FILE);

        let verbose = std::env::var_os("TSF_INDEX_VERBOSE").is_some();
        if verbose {
            println!(
                "[novel-search] 发现 {} 个文件，待建索引 {} 本（共 {} 批，每批 {} 本）",
                scanned.len(),
                pending.len(),
                total_batches,
                batch_size
            );
        }

        let mut stopped_early = false;
        for (batch_idx, chunk) in pending.chunks(batch_size).enumerate() {
            if let Some(limit) = max_batches {
                if batch_idx >= limit {
                    stopped_early = true;
                    break;
                }
            }

            let batch_start = Instant::now();
            let start_book_id = state.manifest.next_book_id;
            let (batch_books, batch_postings) = index_batch_parallel(chunk, start_book_id)?;
            let batch_len = batch_books.len() as u32;
            let end_book_id = start_book_id
                .checked_add(batch_len)
                .context("book_id space exhausted")?;
            active_books.extend(batch_books);

            state.manifest.next_book_id = end_book_id;
            report.rescanned_books += batch_len as usize;

            // Commit every batch, including the last, before replacing the base.
            // Startup can then resume if the final pair replacement fails.
            {
                append_delta_frame(&delta_path, batch_len, end_book_id, &batch_postings)?;
                state.delta_book_count = state.delta_book_count.saturating_add(batch_len);

                state.manifest.books = checkpoint_inventory(
                    &active_books,
                    &pending[((batch_idx + 1) * batch_size).min(pending.len())..],
                    &previous_books,
                );
                state.books_by_id = build_book_id_map(&state.manifest);
                save_deleted_bitmap(&deleted_path, &state.deleted)?;
                save_manifest(&manifest_path, &state.manifest)?;
            }

            for (key, bm) in batch_postings {
                *accumulated.entry(key).or_default() |= bm;
            }
            if verbose {
                println!(
                    "[novel-search] 批次 {}/{} 完成（累计 {}/{} 本，词典键 {}，本批耗时 {:.1}s）",
                    batch_idx + 1,
                    total_batches,
                    report.rescanned_books,
                    pending.len(),
                    accumulated.len(),
                    batch_start.elapsed().as_secs_f64()
                );
            }
        }

        if stopped_early {
            // 仅停留在检查点状态，尚未生成最终 dict.fst / postings.bin
            for (k, bm) in accumulated {
                state.delta.insert(k, bm);
            }
            state.books_by_id = build_book_id_map(&state.manifest);
            report.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            return Ok(report);
        }

        // 全部批次完成：扣减墓碑并一次性流式写入 dict.fst + postings.bin
        if !state.deleted.is_empty() {
            for bm in accumulated.values_mut() {
                *bm -= &state.deleted;
            }
            accumulated.retain(|_, bm| !bm.is_empty());
        }

        // 在替换索引文件前释放旧 Mmap（Windows 必需）
        state.dict = None;
        state.postings_mmap = None;

        let dict_path = self.index_dir.join(DICT_FILE);
        let postings_path = self.index_dir.join(POSTINGS_FILE);
        active_books.sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
        state.manifest.books = active_books;
        state.books_by_id = build_book_id_map(&state.manifest);
        save_deleted_bitmap(&deleted_path, &state.deleted)?;
        save_manifest(&manifest_path, &state.manifest)?;
        write_base_index(&dict_path, &postings_path, &accumulated)?;
        clear_delta_file(&delta_path)?;

        state.delta.clear();
        state.delta_book_count = 0;
        state.deleted.clear();

        save_deleted_bitmap(&deleted_path, &state.deleted)?;
        save_manifest(&manifest_path, &state.manifest)?;

        let (dict, postings_mmap) = open_base_mmaps(&dict_path, &postings_path)?;
        state.dict = dict;
        state.postings_mmap = postings_mmap;

        report.compacted = true;
        report.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        Ok(report)
    }

    /// 在持有写锁的情况下，将主索引（`dict.fst` + `postings.bin`）与 `delta.bin` 归并，
    /// 彻底清除 `deleted.roaring` 中的失效 `BookID`，并重置 `delta.bin` 与 `deleted.roaring`。
    fn compact_locked(&self, state: &mut IndexState) -> Result<()> {
        let mut merged: BTreeMap<u64, RoaringBitmap> = BTreeMap::new();

        // 1. 流式读取旧主索引的全部键值对
        if let (Some(dict), Some(postings_mmap)) = (&state.dict, &state.postings_mmap) {
            let postings_bytes: &[u8] = postings_mmap.as_ref();
            let mut stream = dict.stream();
            while let Some((k_bytes, val)) = stream.next() {
                if k_bytes.len() != 8 {
                    continue;
                }
                let key = u64::from_be_bytes(k_bytes.try_into().unwrap());
                let (offset, len) = unpack_posting_ref(val);
                let end = offset
                    .checked_add(len)
                    .context("corrupted posting offset/len in dict.fst")?;
                anyhow::ensure!(
                    end <= postings_bytes.len(),
                    "posting slice out of bounds during compaction"
                );
                let mut bm = RoaringBitmap::deserialize_from(&postings_bytes[offset..end])?;
                if !state.deleted.is_empty() {
                    bm -= &state.deleted;
                }
                if !bm.is_empty() {
                    merged.insert(key, bm);
                }
            }
        }

        // 2. 并入内存中的 delta 位图并扣除墓碑
        for (&key, bm) in &state.delta {
            let mut delta_bm = bm.clone();
            if !state.deleted.is_empty() {
                delta_bm -= &state.deleted;
            }
            if !delta_bm.is_empty() {
                *merged.entry(key).or_default() |= delta_bm;
            }
        }

        // Finish staging before releasing the working index or its delta.
        let dict_path = self.index_dir.join(DICT_FILE);
        let postings_path = self.index_dir.join(POSTINGS_FILE);
        let (dict_tmp, postings_tmp) = stage_base_index(&dict_path, &postings_path, &merged)?;

        // 3. 释放旧 Mmap 句柄（Windows 平台替换映射文件前必须先解除映射）
        state.dict = None;
        state.postings_mmap = None;

        // Reopen the recovered pair even when publishing fails, so a failed
        // compaction does not disable searches in the running process.
        let published = publish_base_index(&dict_path, &postings_path, &dict_tmp, &postings_tmp);
        let (dict, postings_mmap) = open_base_mmaps(&dict_path, &postings_path)?;
        state.dict = dict;
        state.postings_mmap = postings_mmap;
        published?;

        // 5. 清空 delta.bin 与 deleted.roaring
        clear_delta_file(&self.index_dir.join(DELTA_FILE))?;
        save_deleted_bitmap(&self.index_dir.join(DELETED_FILE), &RoaringBitmap::new())?;
        state.delta.clear();
        state.delta_book_count = 0;
        state.deleted.clear();

        Ok(())
    }
}

// Keep the stable identities of unprocessed updates in every checkpoint. Their
// postings may need rebuilding after restart, but their personal records do not.
fn checkpoint_inventory(
    active: &[BookMeta],
    pending: &[PendingIndexBook],
    previous: &HashMap<u32, BookMeta>,
) -> Vec<BookMeta> {
    let mut books = active.to_vec();
    for item in pending {
        if let Some(old) = item.stable_book_id.and_then(|id| previous.get(&id)) {
            let mut old = old.clone();
            old.relative_path = item.scanned.relative_path.clone();
            books.push(old);
        }
    }
    books.sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
    books
}

/// 利用 `rayon` 多核并行处理单批书籍，并在每个工作线程内即时折叠为压缩 `RoaringBitmap`，
/// 避免整批 `Vec<u64>` 同时驻留内存导致峰值内存暴涨。
fn index_batch_parallel(
    batch: &[PendingIndexBook],
    start_book_id: u32,
) -> Result<(Vec<BookMeta>, BTreeMap<u64, RoaringBitmap>)> {
    let folded: Result<(Vec<BookMeta>, HashMap<u64, RoaringBitmap>)> = batch
        .par_iter()
        .enumerate()
        .fold(
            || Ok((Vec::new(), HashMap::<u64, RoaringBitmap>::new())),
            |acc_res, (idx, item)| {
                let (mut metas, mut map) = acc_res?;
                let book_id = start_book_id + idx as u32;
                let (meta, keys) = index_single_book_safe(book_id, item)?;
                for key in keys {
                    map.entry(key).or_default().insert(book_id);
                }
                metas.push(meta);
                Ok((metas, map))
            },
        )
        .reduce(
            || Ok((Vec::new(), HashMap::new())),
            |left_res, right_res| {
                let (mut l_metas, mut l_map) = left_res?;
                let (r_metas, r_map) = right_res?;
                l_metas.extend(r_metas);
                if l_map.len() < r_map.len() {
                    let mut merged = r_map;
                    for (k, bm) in l_map {
                        *merged.entry(k).or_default() |= bm;
                    }
                    Ok((l_metas, merged))
                } else {
                    for (k, bm) in r_map {
                        *l_map.entry(k).or_default() |= bm;
                    }
                    Ok((l_metas, l_map))
                }
            },
        );

    let (mut metas, map) = folded?;
    metas.sort_unstable_by_key(|m| m.book_id);
    let ordered: BTreeMap<u64, RoaringBitmap> = map.into_iter().collect();
    Ok((metas, ordered))
}

/// 隔离单个异常文件的读取错误或解析 panic，确保任何坏文件或超长路径都不会中断全库建索引。
fn index_single_book_safe(book_id: u32, item: &PendingIndexBook) -> Result<(BookMeta, Vec<u64>)> {
    let make_err_meta = |err_msg: String| {
        let path = open_readonly_path(&item.scanned.full_path);
        let actual_size = fs::metadata(&path)
            .map(|m| m.len())
            .unwrap_or(item.scanned.file_size);
        let sample_hash = item
            .sample_hash
            .unwrap_or_else(|| compute_sample_hash(&path, actual_size).unwrap_or(0));
        (
            BookMeta {
                book_id,
                stable_book_id: item.stable_book_id.unwrap_or(book_id),
                relative_path: item.scanned.relative_path.clone(),
                file_size: actual_size,
                mtime_sec: item.scanned.mtime_sec,
                mtime_nsec: Some(item.scanned.mtime_nsec),
                sample_hash,
                content_hash: compute_content_hash(&path).ok(),
                is_utf8: false,
                is_gb18030: false,
                format: item
                    .scanned
                    .full_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("txt")
                    .to_ascii_lowercase(),
                char_count: 0,
                error: err_msg,
            },
            Vec::new(),
        )
    };

    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        index_single_book(book_id, item)
    })) {
        Ok(Ok(pair)) => Ok(pair),
        Ok(Err(err)) => Ok(make_err_meta(err.to_string())),
        Err(_) => Ok(make_err_meta("文件结构异常，解析器已安全跳过".to_string())),
    }
}

fn open_readonly_path(path: &Path) -> PathBuf {
    crate::manifest::to_long_path(path)
}

/// 只读读取单本小说（支持 TXT 全编码与 EPUB/DOCX/DOC/ODT/PDF/RTF/HTML/MD/FB2/ZIP），
/// 提取去重后的 Unigram/Bigram 特征键并构建 `BookMeta`。
///
/// 单个损坏或加密文件仅在 `BookMeta.error` 中记录原因，不会中断整批建索引。
fn index_single_book(book_id: u32, item: &PendingIndexBook) -> Result<(BookMeta, Vec<u64>)> {
    let path_buf = open_readonly_path(&item.scanned.full_path);
    let path = path_buf.as_path();
    let file = File::open(path)
        .with_context(|| format!("failed to open novel read-only: {}", path.display()))?;
    let actual_size = file.metadata()?.len();

    let detected = match detect_book_format(path) {
        Ok(fmt) => fmt,
        Err(err) => {
            let sample_hash = item
                .sample_hash
                .unwrap_or_else(|| compute_sample_hash(path, actual_size).unwrap_or(0));
            return Ok((
                BookMeta {
                    book_id,
                    stable_book_id: item.stable_book_id.unwrap_or(book_id),
                    relative_path: item.scanned.relative_path.clone(),
                    file_size: actual_size,
                    mtime_sec: item.scanned.mtime_sec,
                    mtime_nsec: Some(item.scanned.mtime_nsec),
                    sample_hash,
                    content_hash: compute_content_hash(path).ok(),
                    is_utf8: false,
                    is_gb18030: false,
                    format: path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("txt")
                        .to_ascii_lowercase(),
                    char_count: 0,
                    error: err.to_string(),
                },
                Vec::new(),
            ));
        }
    };

    // 主力纯文本快速通道：零拷贝只读 Mmap + 首中尾指纹 + 智能全编码解码
    if detected == BookFormat::Txt {
        let mmap_opt = if actual_size > 0 {
            Some(unsafe {
                Mmap::map(&file).with_context(|| {
                    format!("failed to mmap novel read-only: {}", path.display())
                })?
            })
        } else {
            None
        };
        let raw: &[u8] = mmap_opt.as_deref().unwrap_or(&[]);
        let sample_hash = match item.sample_hash {
            Some(h) if actual_size == item.scanned.file_size => h,
            _ => compute_sample_hash_from_slice(raw),
        };

        let (keys, is_utf8, is_gb18030, char_count, error) = match decode_text_smart(raw, None) {
            Ok((text, enc)) => {
                let keys = extract_document_keys(&text);
                let chars = text.chars().count().min(u32::MAX as usize) as u32;
                (
                    keys,
                    matches!(enc, TextEncoding::Utf8),
                    matches!(enc, TextEncoding::Gb18030),
                    chars,
                    String::new(),
                )
            }
            Err(err) => (Vec::new(), false, false, 0, err.to_string()),
        };

        return Ok((
            BookMeta {
                book_id,
                stable_book_id: item.stable_book_id.unwrap_or(book_id),
                relative_path: item.scanned.relative_path.clone(),
                file_size: actual_size,
                mtime_sec: item.scanned.mtime_sec,
                mtime_nsec: Some(item.scanned.mtime_nsec),
                sample_hash,
                content_hash: Some(compute_content_hash_from_slice(raw)),
                is_utf8,
                is_gb18030,
                format: BookFormat::Txt.as_str().to_string(),
                char_count,
                error,
            },
            keys,
        ));
    }

    // 富格式电子书通道（EPUB / DOCX / DOC / ODT / PDF / RTF / HTML / MD / FB2 / ZIP）
    drop(file);
    let sample_hash = match item.sample_hash {
        Some(h) if actual_size == item.scanned.file_size => h,
        _ => compute_sample_hash(path, actual_size)?,
    };

    let (keys, char_count, error) = match extract_index_text(path) {
        Ok(extracted) => {
            if extracted.text.is_empty() {
                (Vec::new(), 0, String::new())
            } else {
                let keys = extract_document_keys(&extracted.text);
                let chars = extracted.text.chars().count().min(u32::MAX as usize) as u32;
                (keys, chars, String::new())
            }
        }
        Err(err) => (Vec::new(), 0, err.to_string()),
    };

    Ok((
        BookMeta {
            book_id,
            stable_book_id: item.stable_book_id.unwrap_or(book_id),
            relative_path: item.scanned.relative_path.clone(),
            file_size: actual_size,
            mtime_sec: item.scanned.mtime_sec,
            mtime_nsec: Some(item.scanned.mtime_nsec),
            sample_hash,
            content_hash: Some(compute_content_hash(path)?),
            is_utf8: false,
            is_gb18030: false,
            format: detected.as_str().to_string(),
            char_count,
            error,
        },
        keys,
    ))
}

/// 将有序 `BTreeMap<u64, RoaringBitmap>` 一次性流式写入 `dict.fst` 和 `postings.bin`。
fn write_base_index(
    dict_path: &Path,
    postings_path: &Path,
    postings: &BTreeMap<u64, RoaringBitmap>,
) -> Result<()> {
    let (dict_tmp, postings_tmp) = stage_base_index(dict_path, postings_path, postings)?;
    publish_base_index(dict_path, postings_path, &dict_tmp, &postings_tmp)
}

fn stage_base_index(
    dict_path: &Path,
    postings_path: &Path,
    postings: &BTreeMap<u64, RoaringBitmap>,
) -> Result<(PathBuf, PathBuf)> {
    let dict_tmp = temp_path_for(dict_path);
    let postings_tmp = temp_path_for(postings_path);

    {
        let dict_file = File::create(&dict_tmp)
            .with_context(|| format!("failed to create {}", dict_tmp.display()))?;
        let postings_file = File::create(&postings_tmp)
            .with_context(|| format!("failed to create {}", postings_tmp.display()))?;

        let mut fst_builder = MapBuilder::new(BufWriter::new(dict_file))?;
        let mut postings_writer = BufWriter::new(postings_file);

        let mut offset: u64 = 0;
        let mut scratch: Vec<u8> = Vec::with_capacity(4096);

        for (&key, bm) in postings {
            if bm.is_empty() {
                continue;
            }
            scratch.clear();
            bm.serialize_into(&mut scratch)?;
            let len = scratch.len() as u64;
            postings_writer.write_all(&scratch)?;

            let packed_val = pack_posting_ref(offset, len)?;
            fst_builder.insert(key.to_be_bytes(), packed_val)?;
            offset = offset
                .checked_add(len)
                .context("postings.bin size overflow")?;
        }

        let mut dict_writer = fst_builder.into_inner()?;
        dict_writer.flush()?;
        dict_writer.get_ref().sync_all()?;

        postings_writer.flush()?;
        postings_writer.get_ref().sync_all()?;
    }

    Ok((dict_tmp, postings_tmp))
}

// The two base files must be recovered together if replacement is interrupted.
// A durable marker is written only after both previous files have been copied.
fn publish_base_index(
    dict: &Path,
    postings: &Path,
    dict_tmp: &Path,
    postings_tmp: &Path,
) -> Result<()> {
    recover_base_index(dict, postings)?;
    let marker = dict.with_extension("commit");
    let old_dict = dict.with_extension("fst.previous");
    let old_postings = postings.with_extension("bin.previous");
    let dict_existed = dict.exists();
    let postings_existed = postings.exists();
    if dict_existed {
        fs::copy(dict, &old_dict)?;
        OpenOptions::new().write(true).open(&old_dict)?.sync_all()?;
    }
    if postings_existed {
        fs::copy(postings, &old_postings)?;
        OpenOptions::new()
            .write(true)
            .open(&old_postings)?
            .sync_all()?;
    }
    atomic_write_bytes(
        &marker,
        &[
            b'N',
            b'V',
            b'S',
            b'C',
            u8::from(dict_existed),
            u8::from(postings_existed),
        ],
    )?;
    let published = fs::rename(postings_tmp, postings).and_then(|()| fs::rename(dict_tmp, dict));
    if let Err(error) = published {
        recover_base_index(dict, postings).context(format!(
            "index replacement failed: {error}; recovery failed"
        ))?;
        return Err(error.into());
    }
    fs::remove_file(&marker)?;
    if dict_existed {
        let _ = fs::remove_file(old_dict);
    }
    if postings_existed {
        let _ = fs::remove_file(old_postings);
    }
    Ok(())
}

fn recover_base_index(dict: &Path, postings: &Path) -> Result<()> {
    let marker = dict.with_extension("commit");
    let flags = match fs::read(&marker) {
        Ok(flags) => flags,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(
        flags.len() == 6 && &flags[..4] == b"NVSC" && flags[4] <= 1 && flags[5] <= 1,
        "invalid base-index recovery marker"
    );
    for (target, previous, existed) in [
        (dict, dict.with_extension("fst.previous"), flags[4]),
        (postings, postings.with_extension("bin.previous"), flags[5]),
    ] {
        if existed == 1 {
            fs::copy(&previous, target)
                .with_context(|| format!("failed to restore {}", target.display()))?;
            OpenOptions::new().write(true).open(target)?.sync_all()?;
        } else if target.exists() {
            fs::remove_file(target)?;
        }
    }
    fs::remove_file(marker)?;
    let _ = fs::remove_file(dict.with_extension("fst.previous"));
    let _ = fs::remove_file(postings.with_extension("bin.previous"));
    Ok(())
}

/// 只读内存映射 `dict.fst` 与 `postings.bin`（安全处理空文件情况）。
fn open_base_mmaps(
    dict_path: &Path,
    postings_path: &Path,
) -> Result<(Option<FstMap<Mmap>>, Option<Mmap>)> {
    let dict_file =
        File::open(dict_path).with_context(|| format!("failed to open {}", dict_path.display()))?;
    let dict = if dict_file.metadata()?.len() > 0 {
        let mmap = unsafe { Mmap::map(&dict_file)? };
        Some(FstMap::new(mmap).context("failed to load dict.fst")?)
    } else {
        None
    };

    let postings_file = File::open(postings_path)
        .with_context(|| format!("failed to open {}", postings_path.display()))?;
    let postings_mmap = if postings_file.metadata()?.len() > 0 {
        Some(unsafe { Mmap::map(&postings_file)? })
    } else {
        None
    };

    Ok((dict, postings_mmap))
}

/// 读取 `deleted.roaring` 墓碑位图。
pub fn load_deleted_bitmap(path: &Path) -> Result<RoaringBitmap> {
    if !path.exists() {
        return Ok(RoaringBitmap::new());
    }
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    if bytes.is_empty() {
        return Ok(RoaringBitmap::new());
    }
    RoaringBitmap::deserialize_from(&bytes[..])
        .with_context(|| format!("failed to deserialize {}", path.display()))
}

/// 原子持久化 `deleted.roaring` 墓碑位图。
pub fn save_deleted_bitmap(path: &Path, bitmap: &RoaringBitmap) -> Result<()> {
    let mut buf = Vec::with_capacity(bitmap.serialized_size());
    bitmap.serialize_into(&mut buf)?;
    atomic_write_bytes(path, &buf)
}

/// 追加写入一个增量帧到 `delta.bin`（含长度校验与提交游标，崩溃安全）。
fn append_delta_frame(
    path: &Path,
    book_count: u32,
    max_book_id_exclusive: u32,
    entries: &BTreeMap<u64, RoaringBitmap>,
) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }

    let mut payload = Vec::new();
    let mut scratch = Vec::with_capacity(256);
    let mut actual_entries: u64 = 0;

    for (&key, bm) in entries {
        if bm.is_empty() {
            continue;
        }
        scratch.clear();
        bm.serialize_into(&mut scratch)?;
        let bm_len = u32::try_from(scratch.len()).context("delta bitmap exceeds u32::MAX")?;

        payload.extend_from_slice(&key.to_le_bytes());
        payload.extend_from_slice(&bm_len.to_le_bytes());
        payload.extend_from_slice(&scratch);
        actual_entries += 1;
    }

    if actual_entries == 0 {
        return Ok(());
    }

    let mut frame = Vec::with_capacity(DELTA_FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(DELTA_FRAME_MAGIC);
    frame.extend_from_slice(&DELTA_FRAME_VERSION.to_le_bytes());
    frame.extend_from_slice(&book_count.to_le_bytes());
    frame.extend_from_slice(&max_book_id_exclusive.to_le_bytes());
    frame.extend_from_slice(&actual_entries.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    frame.extend_from_slice(&payload);

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("failed to open delta file {}", path.display()))?;
    file.write_all(&frame)?;
    file.sync_data()?;
    Ok(())
}

/// 重置 `delta.bin` 为空文件。
fn clear_delta_file(path: &Path) -> Result<()> {
    atomic_write_bytes(path, &[])
}

/// 加载 `delta.bin` 中所有已提交的完整帧（自动忽略崩溃导致的尾部半写帧或未提交帧）。
fn load_delta_frames(
    path: &Path,
    committed_next_book_id: u32,
) -> Result<(HashMap<u64, RoaringBitmap>, u32)> {
    if !path.exists() {
        return Ok((HashMap::new(), 0));
    }
    let mut file = File::open(path)
        .with_context(|| format!("failed to open delta file {}", path.display()))?;
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;

    let mut delta_map: HashMap<u64, RoaringBitmap> = HashMap::new();
    let mut total_delta_books: u32 = 0;
    let mut cursor: usize = 0;

    while cursor + DELTA_FRAME_HEADER_LEN <= raw.len() {
        let header = &raw[cursor..cursor + DELTA_FRAME_HEADER_LEN];
        if &header[0..4] != DELTA_FRAME_MAGIC {
            break;
        }
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if version != DELTA_FRAME_VERSION {
            bail!("unsupported delta.bin frame version: {version}");
        }
        let book_count = u32::from_le_bytes(header[8..12].try_into().unwrap());
        let max_book_id_exclusive = u32::from_le_bytes(header[12..16].try_into().unwrap());
        let entry_count = u64::from_le_bytes(header[16..24].try_into().unwrap());
        let payload_len = u64::from_le_bytes(header[24..32].try_into().unwrap()) as usize;

        let payload_start = cursor + DELTA_FRAME_HEADER_LEN;
        let payload_end = match payload_start.checked_add(payload_len) {
            Some(end) if end <= raw.len() => end,
            _ => break, // 尾部截断帧（崩溃保护）
        };

        // 若该帧对应的 book_id 尚未提交到 manifest.bin，说明上次崩溃在写 manifest 之前，安全丢弃
        if max_book_id_exclusive > committed_next_book_id {
            break;
        }

        let mut p = payload_start;
        // Reject impossible counts before allocating from a damaged header.
        if entry_count > (payload_len / 12) as u64 {
            break;
        }
        let mut parsed_entries = Vec::with_capacity(entry_count as usize);
        let mut frame_valid = true;
        for _ in 0..entry_count {
            if p + 12 > payload_end {
                frame_valid = false;
                break;
            }
            let key = u64::from_le_bytes(raw[p..p + 8].try_into().unwrap());
            let bm_len = u32::from_le_bytes(raw[p + 8..p + 12].try_into().unwrap()) as usize;
            p += 12;
            if p + bm_len > payload_end {
                frame_valid = false;
                break;
            }
            match RoaringBitmap::deserialize_from(&raw[p..p + bm_len]) {
                Ok(bm) => parsed_entries.push((key, bm)),
                Err(_) => {
                    frame_valid = false;
                    break;
                }
            }
            p += bm_len;
        }

        if !frame_valid || p != payload_end {
            break;
        }

        for (key, bm) in parsed_entries {
            *delta_map.entry(key).or_default() |= bm;
        }
        total_delta_books = total_delta_books.saturating_add(book_count);
        cursor = payload_end;
    }

    if cursor < raw.len() {
        drop(file);
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(cursor as u64)?;
        file.sync_data()?;
    }
    Ok((delta_map, total_delta_books))
}
