use anyhow::{Context, Result};
use jwalk::WalkDir;
use rayon::prelude::*;
use rkyv::{
    check_archived_root, to_bytes, AlignedVec, Archive, Deserialize, Infallible, Serialize,
};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use xxhash_rust::xxh3::{xxh3_64, Xxh3};

const MANIFEST_V2_MAGIC: &[u8; 8] = b"QJMF\x02\0\0\0";

/// 第一级过滤最小文件体积阈值（跳过小于 16 字节的空/无效文件）。
pub const MIN_NOVEL_FILE_SIZE: u64 = 16;

/// 首中尾采样指纹每段采样大小（4KB x 3 = 12KB）。
pub const SAMPLE_CHUNK_BYTES: u64 = 4096;

#[derive(Archive, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[archive(check_bytes)]
pub struct BookMeta {
    pub book_id: u32,
    /// Stable identity retained when a new index document replaces this book.
    pub stable_book_id: u32,
    pub relative_path: String,
    pub file_size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: Option<u32>,
    pub sample_hash: u64,
    /// Full-content baseline; absent only for indexes written by older versions.
    pub content_hash: Option<u64>,
    pub is_utf8: bool,
    /// 纯文本且为严格 GB18030 时为 true（启用 512B 局部窗口 Mmap 直扫）
    pub is_gb18030: bool,
    /// 真实探测出的格式标识（txt / epub / docx / doc / odt / pdf / rtf / html / md / fb2 / zip）
    pub format: String,
    /// 提取出的正文字符总数（供字数展示与字数区间筛选）
    pub char_count: u32,
    /// 解析失败原因（空字符串表示正常；保留损坏/加密文件记录，不中断全库建索引）
    pub error: String,
}

#[derive(Archive, Deserialize, Serialize, Debug, Default, Clone)]
#[archive(check_bytes)]
pub struct LibraryManifest {
    pub next_book_id: u32,
    pub books: Vec<BookMeta>,
}

// Keep the exact pre-v2 archive layout so an existing library needs no full rebuild.
#[derive(Archive, Deserialize, Serialize)]
#[archive(check_bytes)]
struct LegacyBookMeta {
    book_id: u32,
    relative_path: String,
    file_size: u64,
    mtime_sec: i64,
    sample_hash: u64,
    is_utf8: bool,
    is_gb18030: bool,
    format: String,
    char_count: u32,
    error: String,
}

#[derive(Archive, Deserialize, Serialize)]
#[archive(check_bytes)]
struct LegacyManifest {
    next_book_id: u32,
    books: Vec<LegacyBookMeta>,
}

/// 零拷贝访问 `manifest.bin` 的只读视图（基于 `rkyv::check_archived_root`）。
pub struct ArchivedManifestView {
    bytes: AlignedVec,
}

impl ArchivedManifestView {
    /// 读取并校验 `manifest.bin`，不执行反序列化分配，直接以零拷贝方式访问。
    pub fn open(path: &Path) -> Result<Self> {
        let raw = fs::read(path)
            .with_context(|| format!("failed to read manifest file {}", path.display()))?;
        let payload = raw.strip_prefix(MANIFEST_V2_MAGIC);
        let mut aligned = AlignedVec::with_capacity(raw.len());
        aligned.extend_from_slice(payload.unwrap_or(&raw));
        if payload.is_none() {
            let legacy = check_archived_root::<LegacyManifest>(&aligned)
                .map_err(|e| anyhow::anyhow!("legacy manifest rkyv validation failed: {e}"))?;
            let legacy: LegacyManifest = legacy.deserialize(&mut Infallible)?;
            let manifest = LibraryManifest {
                next_book_id: legacy.next_book_id,
                books: legacy
                    .books
                    .into_iter()
                    .map(|b| BookMeta {
                        book_id: b.book_id,
                        stable_book_id: b.book_id,
                        relative_path: b.relative_path,
                        file_size: b.file_size,
                        mtime_sec: b.mtime_sec,
                        mtime_nsec: None,
                        sample_hash: b.sample_hash,
                        content_hash: None,
                        is_utf8: b.is_utf8,
                        is_gb18030: b.is_gb18030,
                        format: b.format,
                        char_count: b.char_count,
                        error: b.error,
                    })
                    .collect(),
            };
            aligned = to_bytes::<_, 4096>(&manifest)
                .map_err(|e| anyhow::anyhow!("failed to upgrade manifest in memory: {e}"))?;
        }
        check_archived_root::<LibraryManifest>(&aligned)
            .map_err(|e| anyhow::anyhow!("manifest rkyv validation failed: {e}"))?;
        Ok(Self { bytes: aligned })
    }

    /// 获取零拷贝归档根引用。
    pub fn archived(&self) -> &ArchivedLibraryManifest {
        // 已在 `open` 中通过 `check_archived_root` 完整校验
        unsafe { rkyv::archived_root::<LibraryManifest>(&self.bytes) }
    }

    /// 反序列化为可修改的 `LibraryManifest`。
    pub fn to_owned_manifest(&self) -> LibraryManifest {
        self.archived()
            .deserialize(&mut Infallible)
            .expect("infallible rkyv deserialize")
    }
}

/// 加载并校验 `manifest.bin`；若文件不存在则返回默认空清单。
pub fn load_manifest(path: &Path) -> Result<LibraryManifest> {
    if !path.exists() {
        return Ok(LibraryManifest::default());
    }
    let view = ArchivedManifestView::open(path)?;
    Ok(view.to_owned_manifest())
}

/// 使用 `rkyv` 序列化并原子落盘 `manifest.bin`。
pub fn save_manifest(path: &Path, manifest: &LibraryManifest) -> Result<()> {
    let encoded = to_bytes::<_, 4096>(manifest)
        .map_err(|e| anyhow::anyhow!("failed to serialize manifest with rkyv: {e}"))?;
    let mut bytes = Vec::with_capacity(MANIFEST_V2_MAGIC.len() + encoded.len());
    bytes.extend_from_slice(MANIFEST_V2_MAGIC);
    bytes.extend_from_slice(&encoded);
    atomic_write_bytes(path, &bytes)
}

/// Only changed metadata requires reading full content; unchanged files retain the fast path.
pub fn compute_content_hash(path: &Path) -> std::io::Result<u64> {
    let mut file = File::open(to_long_path(path))?;
    let mut hasher = Xxh3::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.digest())
}

pub fn compute_content_hash_from_slice(raw: &[u8]) -> u64 {
    xxh3_64(raw)
}

/// 原子写文件（写入临时文件并刷盘后替换目标文件）。
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = temp_path_for(path);
    {
        let mut file = File::create(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to replace {} with {}",
            path.display(),
            tmp_path.display()
        )
    })?;
    Ok(())
}

/// 生成与目标文件位于同一目录下的临时路径，确保 `rename` 为同分区原子操作。
pub fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".tmp.{}", std::process::id()));
    PathBuf::from(os)
}

/// 在 Windows 上对超过常规长度或绝对盘符路径补充 `\\?\` 前缀，避免深层嵌套小说目录触发 MAX_PATH (260) 失败。
pub fn to_long_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if s.len() >= 230 && !s.starts_with(r"\\?\") && s.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(format!(r"\\?\{}", s.replace('/', r"\")));
        }
    }
    path.to_path_buf()
}

/// 计算首 4KB + 中 4KB + 尾 4KB + `file_size` 的 XXH3-64 指纹（耗时 < 0.02ms）。
///
/// 全程使用只读 `File::open`，绝不修改小说文件元数据或时间戳。
pub fn compute_sample_hash(path: &Path, file_size: u64) -> std::io::Result<u64> {
    let open_path = to_long_path(path);
    let mut file = File::open(&open_path)?;
    let mut hasher = Xxh3::new();
    hasher.update(&file_size.to_le_bytes());

    if file_size <= SAMPLE_CHUNK_BYTES * 3 {
        let mut buf = Vec::with_capacity(file_size as usize);
        file.read_to_end(&mut buf)?;
        hasher.update(&buf);
    } else {
        let mut buf = [0u8; SAMPLE_CHUNK_BYTES as usize];
        // 1. 头部 4KB
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
        // 2. 中部 4KB
        file.seek(SeekFrom::Start(file_size / 2 - SAMPLE_CHUNK_BYTES / 2))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
        // 3. 尾部 4KB
        file.seek(SeekFrom::Start(file_size - SAMPLE_CHUNK_BYTES))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }
    Ok(hasher.digest())
}

/// 从已读取或内存映射的完整只读字节切片计算与 [`compute_sample_hash`] 完全一致的 XXH3-64 指纹。
///
/// 用于首次全量建库阶段避免二次打开文件。
pub fn compute_sample_hash_from_slice(raw: &[u8]) -> u64 {
    let file_size = raw.len() as u64;
    let mut hasher = Xxh3::new();
    hasher.update(&file_size.to_le_bytes());

    if file_size <= SAMPLE_CHUNK_BYTES * 3 {
        hasher.update(raw);
    } else {
        let chunk = SAMPLE_CHUNK_BYTES as usize;
        let len = raw.len();
        let mid_start = len / 2 - chunk / 2;
        hasher.update(&raw[..chunk]);
        hasher.update(&raw[mid_start..mid_start + chunk]);
        hasher.update(&raw[len - chunk..]);
    }
    hasher.digest()
}

/// 将 `SystemTime` 转换为 Unix 秒级时间戳。
#[inline]
pub fn system_time_to_unix_secs(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => dur.as_secs() as i64,
        Err(err) => -(err.duration().as_secs() as i64),
    }
}

/// 第一级过滤：白名单判断是否为合法电子书/小说文件。
///
/// 接纳全部受支持的纯 Rust 格式（`.txt`/`.epub`/`.docx`/`.doc`/`.odt`/`.pdf`/`.rtf`/`.html`/`.md`/`.fb2`/`.zip` 等，忽略大小写）且体积 >= 16 字节的常规文件；
/// 跳过 `.` 开头、`~$` 开头、`desktop.ini`、`Thumbs.db`、`.tmp`、`.bak` 等非书籍文件。
#[inline]
pub fn is_valid_novel_filename(file_name: &str, file_size: u64) -> bool {
    if file_size < MIN_NOVEL_FILE_SIZE {
        return false;
    }
    if file_name.starts_with('.') || file_name.starts_with("~$") {
        return false;
    }
    if file_name.eq_ignore_ascii_case("desktop.ini") || file_name.eq_ignore_ascii_case("thumbs.db")
    {
        return false;
    }
    let path = Path::new(file_name);
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => crate::format::is_supported_book_extension(ext),
        None => false,
    }
}

/// 第二级目录遍历扫描出的单个候选文件元数据（不打开文件本体）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    pub relative_path: String,
    pub full_path: PathBuf,
    pub file_size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: u32,
}

/// 标准化相对路径为统一 `/` 分隔符，保证跨平台一致性。
pub fn normalize_relative_path(rel: &Path) -> String {
    let mut parts = Vec::new();
    for comp in rel.components() {
        parts.push(comp.as_os_str().to_string_lossy());
    }
    parts.join("/")
}

/// 使用 `jwalk` 多线程并行遍历书库目录元数据，仅读取操作系统目录项（不打开文件内容）。
pub fn scan_library_metadata(library_root: &Path) -> Result<Vec<ScannedFile>> {
    if !library_root.exists() {
        anyhow::bail!(
            "novel library root does not exist: {}",
            library_root.display()
        );
    }

    let mut files = Vec::new();
    let walker = WalkDir::new(library_root)
        .skip_hidden(false)
        .follow_links(false)
        .process_read_dir(|depth, _path, _state, children| {
            // 仅过滤书库内部以 `.` 开头的隐藏子目录（不误伤 library_root 自身目录名）
            if depth.is_none() {
                return;
            }
            children.retain(|entry_res| match entry_res {
                Ok(entry) => {
                    if entry.file_type().is_dir() {
                        let name = entry.file_name().to_string_lossy();
                        !name.starts_with('.')
                            && name != "青简数据"
                            && name != "_青简"
                            && !name.eq_ignore_ascii_case("search_index")
                    } else {
                        true
                    }
                }
                Err(_) => false,
            });
        });

    for entry_res in walker {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entry.depth == 0 || !entry.file_type().is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy();
        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let file_size = metadata.len();
        if !is_valid_novel_filename(&file_name, file_size) {
            continue;
        }
        let modified = match metadata.modified() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let full_path = entry.path();
        let rel = match full_path.strip_prefix(library_root) {
            Ok(r) => normalize_relative_path(r),
            Err(_) => continue,
        };

        files.push(ScannedFile {
            relative_path: rel,
            full_path,
            file_size,
            mtime_sec: system_time_to_unix_secs(modified),
            mtime_nsec: modified
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0),
        });
    }

    files.sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(files)
}

/// 第三级分流后待建立/更新索引的书籍描述。
#[derive(Debug, Clone)]
pub struct PendingIndexBook {
    pub scanned: ScannedFile,
    pub sample_hash: Option<u64>,
    pub stable_book_id: Option<u32>,
}

/// 三级防误判变化检测结果。
#[derive(Debug, Default)]
pub struct ChangePlan {
    /// 第二级直接命中的未变化书籍（零打开、零读字节、零哈希）
    pub unchanged: Vec<BookMeta>,
    /// 第三级拦截的假修改书籍（mtime 变了但 file_size + sample_hash 未变，零正文重扫）
    pub false_modified: Vec<BookMeta>,
    /// 第三级识别的重命名/移动书籍（复用原 book_id，零正文重扫）
    pub renamed: Vec<BookMeta>,
    /// 需要写入 `deleted.roaring` 的墓碑 book_id（真删除 + 真修改的旧 book_id）
    pub tombstone_book_ids: Vec<u32>,
    /// 真删除数量（不含修改替换掉的旧 ID）
    pub deleted_count: usize,
    /// 真新增待建索引书籍
    pub added: Vec<PendingIndexBook>,
    /// 真修改待重扫索引书籍
    pub modified: Vec<PendingIndexBook>,
}

impl ChangePlan {
    /// 是否有任何元数据或索引需要持久化更新。
    pub fn has_any_change(&self) -> bool {
        !self.false_modified.is_empty()
            || !self.renamed.is_empty()
            || !self.tombstone_book_ids.is_empty()
            || !self.added.is_empty()
            || !self.modified.is_empty()
    }

    /// 真正需要读取全文并提取特征的书籍总数。
    pub fn books_to_scan_count(&self) -> usize {
        self.added.len() + self.modified.len()
    }
}

/// 执行三级防误判变化检测：
/// - 第一级已由 `scan_library_metadata` 完成白名单过滤；
/// - 第二级按 `(relative_path, file_size, mtime_sec)` 极速比对，完全命中者零 I/O；
/// - 第三级仅对元数据变更/新增路径计算 12KB 首中尾 XXH3-64 指纹，精准区分假修改、重命名、真删除、真新增/真修改。
pub fn detect_changes(manifest: &LibraryManifest, scanned: &[ScannedFile]) -> Result<ChangePlan> {
    let mut plan = ChangePlan::default();

    // 首次全量建库快捷路径：manifest 为空时所有扫描文件直接归入 added，
    // 无需在此预先单独打开文件算指纹（构建阶段读文件时一次完成）。
    if manifest.books.is_empty() {
        plan.added = scanned
            .iter()
            .cloned()
            .map(|s| PendingIndexBook {
                scanned: s,
                sample_hash: None,
                stable_book_id: None,
            })
            .collect();
        return Ok(plan);
    }

    let mut old_by_path: HashMap<&str, &BookMeta> = HashMap::with_capacity(manifest.books.len());
    for meta in &manifest.books {
        old_by_path.insert(meta.relative_path.as_str(), meta);
    }

    let mut meta_changed_pairs: Vec<(&BookMeta, &ScannedFile)> = Vec::new();
    let mut new_disk_files: Vec<&ScannedFile> = Vec::new();

    // 第二级：目录项 file_size + mtime_sec 极速快检
    for disk in scanned {
        match old_by_path.remove(disk.relative_path.as_str()) {
            Some(old_meta) => {
                if old_meta.file_size == disk.file_size
                    && old_meta.mtime_sec == disk.mtime_sec
                    && old_meta
                        .mtime_nsec
                        .is_none_or(|value| value == disk.mtime_nsec)
                {
                    // 完全命中：零打开、零读字节、零哈希
                    plan.unchanged.push(old_meta.clone());
                } else {
                    meta_changed_pairs.push((old_meta, disk));
                }
            }
            None => {
                new_disk_files.push(disk);
            }
        }
    }

    // 留在 old_by_path 中的条目为「旧路径已从磁盘消失」
    let missing_old: Vec<&BookMeta> = old_by_path.into_values().collect();

    // 第三级（分支 A）：对同路径但 mtime/size 发生变化的文件并行计算 12KB 首中尾指纹
    let checked_existing: Vec<Result<(&BookMeta, &ScannedFile, u64)>> = meta_changed_pairs
        .par_iter()
        .map(|&(old_meta, disk)| {
            let hash = compute_sample_hash(&disk.full_path, disk.file_size).with_context(|| {
                format!(
                    "failed to compute sample hash for {}",
                    disk.full_path.display()
                )
            })?;
            Ok((old_meta, disk, hash))
        })
        .collect();

    for item in checked_existing {
        let (old_meta, disk, new_hash) = item?;
        let content_unchanged = disk.file_size == old_meta.file_size
            && new_hash == old_meta.sample_hash
            && old_meta.content_hash.is_some()
            && Some(compute_content_hash(&disk.full_path)?) == old_meta.content_hash;
        if content_unchanged {
            // 1. 假修改：仅更新 manifest 中的 mtime_sec，绝不重扫正文
            let mut updated = old_meta.clone();
            updated.mtime_sec = disk.mtime_sec;
            updated.mtime_nsec = Some(disk.mtime_nsec);
            plan.false_modified.push(updated);
        } else {
            // 4a. 真修改：旧 book_id 记入墓碑，新文件安排增量重扫
            plan.tombstone_book_ids.push(old_meta.book_id);
            plan.modified.push(PendingIndexBook {
                scanned: disk.clone(),
                sample_hash: Some(new_hash),
                stable_book_id: Some(old_meta.stable_book_id),
            });
        }
    }

    // 第三级（分支 B）：将消失的旧路径按 (file_size, sample_hash) 建表，拦截重命名/移动
    if new_disk_files.is_empty() {
        // 没有新路径，所有消失的旧路径均为真删除
        for old_meta in missing_old {
            plan.tombstone_book_ids.push(old_meta.book_id);
            plan.deleted_count += 1;
        }
    } else if missing_old.is_empty() {
        // 没有消失的旧路径，所有新路径均为真新增（sample_hash 延迟到建索引读取文件时计算也可，
        // 这里预先算 12KB 指纹开销极小且统一结构）
        let hashed_new: Vec<Result<(&ScannedFile, u64)>> = new_disk_files
            .par_iter()
            .map(|&disk| {
                let hash =
                    compute_sample_hash(&disk.full_path, disk.file_size).with_context(|| {
                        format!(
                            "failed to compute sample hash for new file {}",
                            disk.full_path.display()
                        )
                    })?;
                Ok((disk, hash))
            })
            .collect();
        for item in hashed_new {
            let (disk, hash) = item?;
            plan.added.push(PendingIndexBook {
                scanned: disk.clone(),
                sample_hash: Some(hash),
                stable_book_id: None,
            });
        }
    } else {
        // 同时存在消失的旧路径与新路径：用 (file_size, sample_hash) 精准匹配重命名/移动
        let mut missing_by_fp: HashMap<(u64, u64), Vec<BookMeta>> =
            HashMap::with_capacity(missing_old.len());
        for old_meta in missing_old {
            missing_by_fp
                .entry((old_meta.file_size, old_meta.sample_hash))
                .or_default()
                .push(old_meta.clone());
        }
        // 为了确定性匹配，按 book_id 降序排好，pop 时优先复用较小 book_id
        for bucket in missing_by_fp.values_mut() {
            bucket.sort_unstable_by_key(|a| std::cmp::Reverse(a.book_id));
        }

        let hashed_new: Vec<Result<(&ScannedFile, u64)>> = new_disk_files
            .par_iter()
            .map(|&disk| {
                let hash =
                    compute_sample_hash(&disk.full_path, disk.file_size).with_context(|| {
                        format!(
                            "failed to compute sample hash for new file {}",
                            disk.full_path.display()
                        )
                    })?;
                Ok((disk, hash))
            })
            .collect();

        for item in hashed_new {
            let (disk, hash) = item?;
            let key = (disk.file_size, hash);
            if let Some(bucket) = missing_by_fp.get_mut(&key) {
                if let Some(mut reused) = bucket.pop() {
                    let full_hash = compute_content_hash(&disk.full_path)?;
                    if let Some(old_hash) = reused.content_hash {
                        if full_hash != old_hash {
                            bucket.push(reused);
                            plan.added.push(PendingIndexBook {
                                scanned: disk.clone(),
                                sample_hash: Some(hash),
                                stable_book_id: None,
                            });
                            continue;
                        }
                    } else {
                        // Legacy samples cannot establish equality: rebuild the document,
                        // retaining the identity used by existing personal records.
                        plan.tombstone_book_ids.push(reused.book_id);
                        plan.modified.push(PendingIndexBook {
                            scanned: disk.clone(),
                            sample_hash: Some(hash),
                            stable_book_id: Some(reused.stable_book_id),
                        });
                        continue;
                    }
                    // 2. 重命名或移动位置：直接复用原 book_id，仅更新路径与 mtime_sec
                    reused.relative_path = disk.relative_path.clone();
                    reused.mtime_sec = disk.mtime_sec;
                    reused.mtime_nsec = Some(disk.mtime_nsec);
                    plan.renamed.push(reused);
                    continue;
                }
            }
            // 4b. 真新增：无匹配指纹
            plan.added.push(PendingIndexBook {
                scanned: disk.clone(),
                sample_hash: Some(hash),
                stable_book_id: None,
            });
        }

        // 3. 仍未匹配到的消失旧路径 -> 真删除
        for bucket in missing_by_fp.into_values() {
            for old_meta in bucket {
                plan.tombstone_book_ids.push(old_meta.book_id);
                plan.deleted_count += 1;
            }
        }
    }

    Ok(plan)
}

/// 根据 `LibraryManifest` 构建按 `book_id` 快速定位的索引表。
pub fn build_book_id_map(manifest: &LibraryManifest) -> HashMap<u32, BookMeta> {
    let mut map = HashMap::with_capacity(manifest.books.len());
    for meta in &manifest.books {
        map.insert(meta.book_id, meta.clone());
    }
    map
}
