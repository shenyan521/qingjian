use encoding_rs::GB18030;
use novel_search::{
    compute_sample_hash, load_manifest, ArchivedManifestView, IndexConfig, NovelSearchEngine,
    DELETED_FILE, DELTA_FILE, DICT_FILE, MANIFEST_FILE, POSTINGS_FILE,
};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempWorkspace {
    root: PathBuf,
    lib_dir: PathBuf,
    index_dir: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "novel_search_test_{}_{}_{}_{}",
            tag,
            std::process::id(),
            seq,
            stamp
        ));
        let lib_dir = root.join("library");
        let index_dir = root.join("app_data").join("search_index");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&index_dir).unwrap();
        Self {
            root,
            lib_dir,
            index_dir,
        }
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write_utf8_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content.as_bytes()).unwrap();
}

#[test]
fn truncated_delta_tail_does_not_hide_later_updates_after_restart() {
    let env = TempWorkspace::new("delta_tail_recovery");
    write_utf8_file(&env.lib_dir.join("base.txt"), "这是主索引中的青山故事。");
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
    drop(engine);
    let mut delta = OpenOptions::new()
        .create(true)
        .append(true)
        .open(env.index_dir.join(DELTA_FILE))
        .unwrap();
    delta
        .write_all(b"NVSB\x01\x00\x00\x00partial-frame")
        .unwrap();
    drop(delta);
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    write_utf8_file(&env.lib_dir.join("new.txt"), "后续增量赤月");
    engine.sync_incremental().unwrap();
    assert_eq!(engine.search("赤月", 0, 10).unwrap().hits.len(), 1);
    drop(engine);
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(engine.search("赤月", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
}

#[test]
fn failed_compaction_keeps_both_base_and_incremental_hits_available() {
    let env = TempWorkspace::new("compaction_failure");
    write_utf8_file(&env.lib_dir.join("base.txt"), "这是主索引中的青山故事。");
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
    write_utf8_file(&env.lib_dir.join("new.txt"), "后续增量赤月");
    engine.sync_incremental().unwrap();
    let blocked = novel_search::manifest::temp_path_for(&env.index_dir.join(DICT_FILE));
    fs::create_dir(&blocked).unwrap();
    assert!(engine.compact().is_err());
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("赤月", 0, 10).unwrap().hits.len(), 1);
    fs::remove_dir(&blocked).unwrap();
    assert!(engine.compact().unwrap());
    assert_eq!(engine.search("赤月", 0, 10).unwrap().hits.len(), 1);
}

#[test]
fn interrupted_base_replacement_restores_the_matching_pair_before_opening() {
    let env = TempWorkspace::new("base_replacement_recovery");
    write_utf8_file(&env.lib_dir.join("base.txt"), "这是主索引中的青山故事。");
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    write_utf8_file(&env.lib_dir.join("new.txt"), "这是后续增量中的赤月故事。");
    engine.sync_incremental().unwrap();
    drop(engine);
    let dict = env.index_dir.join(DICT_FILE);
    let postings = env.index_dir.join(POSTINGS_FILE);
    fs::copy(&dict, dict.with_extension("fst.previous")).unwrap();
    fs::copy(&postings, postings.with_extension("bin.previous")).unwrap();
    fs::write(dict.with_extension("commit"), b"NVSC\x01\x01").unwrap();
    fs::write(&postings, b"interrupted new postings").unwrap();
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("赤月", 0, 10).unwrap().hits.len(), 1);
    assert!(!dict.with_extension("commit").exists());
}

#[test]
fn impossible_delta_entry_count_is_rejected_without_panicking_or_allocating() {
    let env = TempWorkspace::new("delta_entry_count");
    write_utf8_file(&env.lib_dir.join("base.txt"), "这是主索引中的青山故事。");
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    let next = engine.manifest_snapshot().next_book_id;
    drop(engine);
    let mut frame = b"NVSB".to_vec();
    frame.extend_from_slice(&1u32.to_le_bytes());
    frame.extend_from_slice(&1u32.to_le_bytes());
    frame.extend_from_slice(&next.to_le_bytes());
    frame.extend_from_slice(&u64::MAX.to_le_bytes());
    frame.extend_from_slice(&0u64.to_le_bytes());
    fs::write(env.index_dir.join(DELTA_FILE), frame).unwrap();
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(
        fs::metadata(env.index_dir.join(DELTA_FILE)).unwrap().len(),
        0
    );
}

#[test]
fn missing_base_files_rebuild_search_without_changing_personal_record_identity() {
    for missing in [vec![DICT_FILE], vec![DICT_FILE, POSTINGS_FILE]] {
        let env = TempWorkspace::new("missing_base_recovery");
        write_utf8_file(&env.lib_dir.join("base.txt"), "这是主索引中的青山故事。");
        let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
        let stable_id = engine.manifest_snapshot().books[0].stable_book_id;
        drop(engine);
        for name in missing {
            fs::remove_file(env.index_dir.join(name)).unwrap();
        }
        let (engine, report) =
            NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
        assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
        assert_eq!(
            engine.manifest_snapshot().books[0].stable_book_id,
            stable_id
        );
        assert_eq!(report.rescanned_books, 1);
        assert_eq!(report.modified_books, 0);
        assert_eq!(report.recovered_books, 1);
    }
}

#[test]
fn resuming_missing_base_recovery_keeps_identity_for_not_yet_rebuilt_books() {
    let env = TempWorkspace::new("missing_base_checkpoint_identity");
    for name in ["a", "b", "c"] {
        write_utf8_file(
            &env.lib_dir.join(format!("{name}.txt")),
            &format!("这是{name}书中的青山故事。"),
        );
    }
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    let original: std::collections::HashMap<_, _> = engine
        .manifest_snapshot()
        .books
        .into_iter()
        .map(|b| (b.relative_path, b.stable_book_id))
        .collect();
    drop(engine);
    for name in [DICT_FILE, POSTINGS_FILE] {
        fs::remove_file(env.index_dir.join(name)).unwrap();
    }
    NovelSearchEngine::build_partial_checkpoint(
        &env.lib_dir,
        &env.index_dir,
        IndexConfig {
            batch_size: 1,
            compaction_threshold: 100,
        },
        1,
    )
    .unwrap();
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    for book in engine.manifest_snapshot().books {
        assert_eq!(book.stable_book_id, original[&book.relative_path]);
    }
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 3);
}

#[test]
fn an_explicit_hidden_library_root_is_scanned_but_hidden_subfolders_are_skipped() {
    let env = TempWorkspace::new("explicit_hidden_root");
    let library = env.root.join(".chosen-library");
    write_utf8_file(&library.join("book.txt"), "这是所选书库中的青山故事。");
    write_utf8_file(
        &library.join(".ignored/book.txt"),
        "这是隐藏子目录中的赤月故事。",
    );
    let (engine, report) = NovelSearchEngine::open_or_init(&library, &env.index_dir).unwrap();
    assert_eq!(report.total_files_seen, 1);
    assert_eq!(engine.search("青山", 0, 10).unwrap().hits.len(), 1);
    assert_eq!(engine.search("赤月", 0, 10).unwrap().hits.len(), 0);
}

fn write_utf8_bom_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(content.as_bytes());
    fs::write(path, bytes).unwrap();
}

fn write_gbk_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let (encoded, _, had_errors) = GB18030.encode(content);
    assert!(!had_errors, "GB18030 encoding failed unexpectedly");
    fs::write(path, encoded.as_ref()).unwrap();
}

/// 生成大于 16KB 的小说正文，确保命中 12KB 首中尾采样指纹分支（> 12*1024 字节）。
fn make_large_novel(chapter1: &str, body_keyword: &str, tail_note: &str) -> String {
    let mut s = String::with_capacity(24 * 1024);
    s.push_str(chapter1);
    s.push('\n');
    for i in 0..180 {
        s.push_str(&format!(
            "山风拂过青翠竹林，远方云雾缭绕，修士盘膝吐纳灵气第{}周天。\n",
            i
        ));
    }
    s.push_str("第二章 秘境惊变\n");
    s.push_str(&format!(
        "就在众人束手无策之际，主角亮出底牌：{}，瞬间扭转战局。\n",
        body_keyword
    ));
    for i in 0..180 {
        s.push_str(&format!(
            "石殿深处符文闪烁，古籍残页静静躺在玉台之上第{}页。\n",
            i
        ));
    }
    s.push_str(tail_note);
    s.push('\n');
    s
}

/// 验收测试 1：首次全量构建测试
/// 对包含 UTF-8（含 BOM）与 GBK/GB18030 编码的小说目录执行 `open_or_init`，
/// 验证生成 `manifest.bin`、`dict.fst`、`postings.bin`、`deleted.roaring`，
/// 同时验证第一级白名单跳过垃圾文件，且双编码全文检索与章节回溯正确。
#[test]
fn test_1_initial_full_build_utf8_and_gbk() {
    let ws = TempWorkspace::new("full_build");

    // 1) UTF-8 小说（> 16KB）
    write_utf8_file(
        &ws.lib_dir.join("凡人修仙传.txt"),
        &make_large_novel(
            "第一章 离开七玄门",
            "韩立催动青竹蜂云剑斩破迷雾",
            "尾声：七玄门旧事已成云烟。",
        ),
    );
    // 2) UTF-8 带 BOM 小说
    write_utf8_bom_file(
        &ws.lib_dir.join("仙侠/诛仙.TXT"),
        "第一回 情撼九天\n张小凡手握噬魂棍站在青云山巅，风声呼啸。\n",
    );
    // 3) GBK / GB18030 小说（> 16KB）
    write_gbk_file(
        &ws.lib_dir.join("经典/雪中悍刀行.txt"),
        &make_large_novel(
            "第十五章 剑来",
            "老剑神李淳罡一声剑来震动江南武林",
            "尾声：北凉铁骑甲天下。",
        ),
    );

    // 4) 第一级白名单必须过滤掉的非小说/临时/过小文件
    write_utf8_file(
        &ws.lib_dir.join("desktop.ini"),
        "[.ShellClassInfo]\nIconResource=1\n",
    );
    write_utf8_file(
        &ws.lib_dir.join("Thumbs.db"),
        "binary thumbs placeholder content",
    );
    write_utf8_file(
        &ws.lib_dir.join("~$凡人修仙传.txt"),
        "临时编辑锁文件包含韩立二字",
    );
    write_utf8_file(
        &ws.lib_dir.join(".hidden_book.txt"),
        "隐藏文件包含韩立与剑来",
    );
    write_utf8_file(&ws.lib_dir.join("backup.bak"), "备份文件包含韩立与剑来");
    write_utf8_file(&ws.lib_dir.join("cache.tmp"), "临时文件包含韩立与剑来");
    write_utf8_file(&ws.lib_dir.join("too_small.txt"), "短"); // < 16 bytes

    let (engine, report) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();

    // 验证 4 个核心索引文件已落盘于应用专属索引目录（未污染小说目录）
    assert!(ws.index_dir.join(MANIFEST_FILE).exists());
    assert!(ws.index_dir.join(DICT_FILE).exists());
    assert!(ws.index_dir.join(POSTINGS_FILE).exists());
    assert!(ws.index_dir.join(DELETED_FILE).exists());
    assert!(!ws.lib_dir.join(MANIFEST_FILE).exists());

    // 验证仅索引了 3 本合法小说，垃圾文件全部被第一级过滤拦截
    assert_eq!(report.total_files_seen, 3);
    assert_eq!(report.added_books, 3);
    assert_eq!(report.rescanned_books, 3);
    assert!(report.compacted);

    // 验证 rkyv 零拷贝视图可读且编码标记正确
    let view = ArchivedManifestView::open(&ws.index_dir.join(MANIFEST_FILE)).unwrap();
    assert_eq!(view.archived().books.len(), 3);
    let manifest = engine.manifest_snapshot();
    let fanren = manifest
        .books
        .iter()
        .find(|b| b.relative_path == "凡人修仙传.txt")
        .unwrap();
    let xuezhong = manifest
        .books
        .iter()
        .find(|b| b.relative_path == "经典/雪中悍刀行.txt")
        .unwrap();
    assert!(fanren.is_utf8);
    assert!(!xuezhong.is_utf8);

    // 验证 UTF-8 检索、章节名回溯与高亮字节区间
    let res_utf8 = engine.search("青竹蜂云剑", 0, 20).unwrap();
    assert_eq!(res_utf8.total_matched_books, 1);
    assert_eq!(res_utf8.hits.len(), 1);
    let hit = &res_utf8.hits[0];
    assert_eq!(hit.relative_path, "凡人修仙传.txt");
    assert_eq!(hit.chapter_title.as_deref(), Some("第二章 秘境惊变"));
    assert!(!hit.match_byte_ranges.is_empty());
    let (s, e) = hit.match_byte_ranges[0];
    assert_eq!(&hit.paragraph_text[s..e], "青竹蜂云剑");

    // 验证 GBK/GB18030 检索（局部 512B 窗口解码，不整本转码）与章节名回溯
    let res_gbk = engine.search("李淳罡一声剑来", 0, 20).unwrap();
    assert_eq!(res_gbk.total_matched_books, 1);
    assert_eq!(res_gbk.hits.len(), 1);
    let gbk_hit = &res_gbk.hits[0];
    assert_eq!(gbk_hit.relative_path, "经典/雪中悍刀行.txt");
    assert_eq!(gbk_hit.chapter_title.as_deref(), Some("第二章 秘境惊变"));
    let (gs, ge) = gbk_hit.match_byte_ranges[0];
    assert_eq!(&gbk_hit.paragraph_text[gs..ge], "李淳罡一声剑来");

    // 验证 UTF-8 BOM 小说也可正常命中
    let res_bom = engine.search("噬魂棍", 0, 20).unwrap();
    assert_eq!(res_bom.total_matched_books, 1);
    assert_eq!(
        res_bom.hits[0].chapter_title.as_deref(),
        Some("第一回 情撼九天")
    );
}

/// 验收测试 2：零扫描幂等性测试
/// 紧接着第二次调用 `open_or_init`，断言触发重扫的书籍数量为 `0`。
#[test]
fn test_2_zero_rescan_idempotency() {
    let ws = TempWorkspace::new("idempotency");
    write_utf8_file(
        &ws.lib_dir.join("book_a.txt"),
        "第一章 启程\n少年背起行囊踏上漫漫求道长路。\n",
    );
    write_gbk_file(
        &ws.lib_dir.join("book_b.txt"),
        "第一回 江湖夜雨\n客栈窗外细雨绵绵，剑客独酌残酒。\n",
    );

    let (engine1, first_report) =
        NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(first_report.rescanned_books, 2);
    drop(engine1);

    // 第二次打开：日常启动应 100% 命中二级目录项缓存，零重扫、零写盘
    let (engine2, second_report) =
        NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(second_report.rescanned_books, 0);
    assert_eq!(second_report.unchanged_books, 2);
    assert_eq!(second_report.added_books, 0);
    assert_eq!(second_report.modified_books, 0);
    assert_eq!(second_report.deleted_books, 0);
    assert_eq!(second_report.false_modified_books, 0);
    assert_eq!(second_report.renamed_books, 0);
    assert!(!second_report.compacted);

    // 确认检索功能完全正常
    let res = engine2.search("江湖夜雨", 0, 10).unwrap();
    assert_eq!(res.total_matched_books, 1);
    assert_eq!(res.hits[0].relative_path, "book_b.txt");
}

/// 验收测试 3：假修改防误判测试
/// 手动修改某本小说的 `mtime`（`File::set_modified`）但不改内容，
/// 调用 `sync_incremental`，断言触发正文重扫的书籍数量为 `0`，且 `manifest.bin` 时间戳已自动对齐。
#[test]
fn test_3_false_modification_mtime_only_no_rescan() {
    let ws = TempWorkspace::new("false_mod");
    let target_path = ws.lib_dir.join("诡秘之主.txt");
    write_utf8_file(
        &target_path,
        &make_large_novel(
            "第一章 绯红",
            "克莱恩在灰雾之上召开塔罗会",
            "尾声：赞美愚者。",
        ),
    );
    write_utf8_file(
        &ws.lib_dir.join("其他小说.txt"),
        "第一章 平静日常\n这是一本未被改动过的普通小说。\n",
    );

    let (engine, init_report) =
        NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(init_report.rescanned_books, 2);

    let before_manifest = engine.manifest_snapshot();
    let before_meta = before_manifest
        .books
        .iter()
        .find(|b| b.relative_path == "诡秘之主.txt")
        .unwrap()
        .clone();

    // 人为将 mtime 向前拨快 120 秒（模拟外部软件无修改保存、网盘同步刷新时间戳等场景）
    let new_mtime = SystemTime::now() + Duration::from_secs(120);
    let new_mtime_sec = new_mtime.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    assert_ne!(new_mtime_sec, before_meta.mtime_sec);

    let f = OpenOptions::new().write(true).open(&target_path).unwrap();
    f.set_modified(new_mtime).unwrap();
    drop(f);

    let sync_report = engine.sync_incremental().unwrap();
    // 关键断言：假修改绝不触发正文重扫！
    assert_eq!(sync_report.rescanned_books, 0);
    assert_eq!(sync_report.modified_books, 0);
    assert_eq!(sync_report.false_modified_books, 1);
    assert_eq!(sync_report.unchanged_books, 1);
    assert_eq!(engine.deleted_count(), 0);
    assert_eq!(engine.delta_book_count(), 0);

    // 验证磁盘上的 manifest.bin 时间戳已自动对齐，且 book_id 与 sample_hash 保持不变
    let disk_manifest = load_manifest(&ws.index_dir.join(MANIFEST_FILE)).unwrap();
    let after_meta = disk_manifest
        .books
        .iter()
        .find(|b| b.relative_path == "诡秘之主.txt")
        .unwrap();
    assert_eq!(after_meta.book_id, before_meta.book_id);
    assert_eq!(after_meta.sample_hash, before_meta.sample_hash);
    assert_eq!(after_meta.mtime_sec, new_mtime_sec);

    // 再次调用 sync_incremental，应全部走二级快检零哈希命中
    let follow_up = engine.sync_incremental().unwrap();
    assert_eq!(follow_up.rescanned_books, 0);
    assert_eq!(follow_up.false_modified_books, 0);
    assert_eq!(follow_up.unchanged_books, 2);
}

/// 验收测试 4：文件重命名防误扫测试
/// 将某本小说重命名（含移动到子目录），调用 `sync_incremental`，
/// 断言复用原 `book_id` 且触发正文重扫的书籍数量为 `0`。
#[test]
fn test_4_rename_reuses_book_id_no_rescan() {
    let ws = TempWorkspace::new("rename");
    let old_path = ws.lib_dir.join("原名_遮天.txt");
    write_utf8_file(
        &old_path,
        &make_large_novel(
            "第一章 九龙拉棺",
            "叶凡登上泰山玉皇顶目睹青铜古棺降临",
            "尾声：荒古禁地传说。",
        ),
    );
    write_gbk_file(
        &ws.lib_dir.join("盘龙.txt"),
        "第一章 玉兰大陆\n林雷在乌山镇后院拾起盘龙戒指。\n",
    );

    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    let orig_meta = engine
        .manifest_snapshot()
        .books
        .into_iter()
        .find(|b| b.relative_path == "原名_遮天.txt")
        .unwrap();

    // 重命名并移动到子文件夹
    let new_path = ws.lib_dir.join("玄幻/辰东_遮天精校版.txt");
    fs::create_dir_all(new_path.parent().unwrap()).unwrap();
    fs::rename(&old_path, &new_path).unwrap();

    let report = engine.sync_incremental().unwrap();
    // 关键断言：重命名零重扫、零删除墓碑、零新增 delta
    assert_eq!(report.rescanned_books, 0);
    assert_eq!(report.renamed_books, 1);
    assert_eq!(report.added_books, 0);
    assert_eq!(report.deleted_books, 0);
    assert_eq!(engine.deleted_count(), 0);
    assert_eq!(engine.delta_book_count(), 0);

    // 验证磁盘 manifest.bin 复用了原 book_id 且更新了 relative_path
    let disk_manifest = load_manifest(&ws.index_dir.join(MANIFEST_FILE)).unwrap();
    let renamed_meta = disk_manifest
        .books
        .iter()
        .find(|b| b.relative_path == "玄幻/辰东_遮天精校版.txt")
        .unwrap();
    assert_eq!(renamed_meta.book_id, orig_meta.book_id);
    assert_eq!(renamed_meta.sample_hash, orig_meta.sample_hash);
    assert!(disk_manifest
        .books
        .iter()
        .all(|b| b.relative_path != "原名_遮天.txt"));

    // 验证检索立即可按新路径打开文件并返回原 book_id
    let res = engine.search("青铜古棺降临", 0, 10).unwrap();
    assert_eq!(res.total_matched_books, 1);
    assert_eq!(res.hits[0].book_id, orig_meta.book_id);
    assert_eq!(res.hits[0].relative_path, "玄幻/辰东_遮天精校版.txt");
}

/// 验收测试 5：真修改与删除增量测试
/// 修改 1 本小说的正文并删除 1 本小说，调用 `sync_incremental`，
/// 断言旧内容立即搜不到、新内容立即能搜到，且仅扫描了被修改的那 1 本小说。
#[test]
fn test_5_true_modify_and_delete_incremental() {
    let ws = TempWorkspace::new("modify_delete");
    let book_keep = ws.lib_dir.join("未变动.txt");
    let book_mod = ws.lib_dir.join("待修改.txt");
    let book_del = ws.lib_dir.join("待删除.txt");

    write_utf8_file(
        &book_keep,
        "第一章 恒久不变\n这本小说的专属暗语是星辰大海永流传。\n",
    );
    write_utf8_file(
        &book_mod,
        "第一章 旧版开篇\n昔日绝学名为寒冰裂天掌，威震武林。\n",
    );
    write_gbk_file(
        &book_del,
        "第一回 即将消失\n消失秘籍记载着九阴白骨爪的全部心法。\n",
    );

    let (engine, init_report) =
        NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(init_report.rescanned_books, 3);

    // 修改前确认旧词与待删书均可搜到
    assert_eq!(
        engine
            .search("寒冰裂天掌", 0, 10)
            .unwrap()
            .total_matched_books,
        1
    );
    assert_eq!(
        engine
            .search("九阴白骨爪", 0, 10)
            .unwrap()
            .total_matched_books,
        1
    );

    // 真修改 1 本正文 + 真删除 1 本小说
    write_utf8_file(
        &book_mod,
        "第一章 修订新版\n经过作者大改，如今绝学更名为焚天烈焰剑诀，威力倍增！\n",
    );
    fs::remove_file(&book_del).unwrap();

    let report = engine.sync_incremental().unwrap();
    // 关键断言：仅扫描了被修改的那 1 本小说，其余未动书籍零重扫
    assert_eq!(report.rescanned_books, 1);
    assert_eq!(report.modified_books, 1);
    assert_eq!(report.deleted_books, 1);
    assert_eq!(report.unchanged_books, 1);
    assert_eq!(report.added_books, 0);
    // 旧的 modified book_id + 被删除的 book_id = 2 条墓碑
    assert_eq!(engine.deleted_count(), 2);
    assert_eq!(engine.delta_book_count(), 1);
    assert!(ws.index_dir.join(DELTA_FILE).metadata().unwrap().len() > 0);

    // 旧内容与已删除书籍内容立即搜不到
    let old_mod_res = engine.search("寒冰裂天掌", 0, 10).unwrap();
    assert_eq!(old_mod_res.total_matched_books, 0);
    assert!(old_mod_res.hits.is_empty());

    let deleted_res = engine.search("九阴白骨爪", 0, 10).unwrap();
    assert_eq!(deleted_res.total_matched_books, 0);
    assert!(deleted_res.hits.is_empty());

    // 新内容立即能搜到，且未变动书籍依然命中
    let new_mod_res = engine.search("焚天烈焰剑诀", 0, 10).unwrap();
    assert_eq!(new_mod_res.total_matched_books, 1);
    assert_eq!(new_mod_res.hits.len(), 1);
    assert_eq!(new_mod_res.hits[0].relative_path, "待修改.txt");
    assert_eq!(
        new_mod_res.hits[0].chapter_title.as_deref(),
        Some("第一章 修订新版")
    );
    let (s, e) = new_mod_res.hits[0].match_byte_ranges[0];
    assert_eq!(&new_mod_res.hits[0].paragraph_text[s..e], "焚天烈焰剑诀");

    let keep_res = engine.search("星辰大海永流传", 0, 10).unwrap();
    assert_eq!(keep_res.total_matched_books, 1);

    // 重启引擎加载持久化后的 delta.bin + deleted.roaring，结果仍完全一致且零重扫
    drop(engine);
    let (reopened, reopen_report) =
        NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(reopen_report.rescanned_books, 0);
    assert_eq!(reopened.search("寒冰裂天掌", 0, 10).unwrap().hits.len(), 0);
    assert_eq!(reopened.search("九阴白骨爪", 0, 10).unwrap().hits.len(), 0);
    assert_eq!(
        reopened.search("焚天烈焰剑诀", 0, 10).unwrap().hits.len(),
        1
    );
}

/// 附加测试 6：双字假阳性（False Positives）精准过滤与分页顺延补齐
#[test]
fn test_6_bigram_false_positive_filtering_and_backfill() {
    let ws = TempWorkspace::new("false_positive");

    // 假阳性书：分散包含 "杀人"、"人放"、"放火"，但绝无连续的 "杀人放火"
    write_utf8_file(
        &ws.lib_dir.join("01_假阳性.txt"),
        "第一章 误导\n这里提到杀人。\n第二章 放风\n牧人放羊在草地。\n第三章 篝火\n夜里放火把照明。\n",
    );
    // 真实命中书 1
    write_utf8_file(
        &ws.lib_dir.join("02_真命中A.txt"),
        "第三章 黑风寨\n魔道修士杀人放火无恶不作，终遭天谴。\n",
    );
    // 真实命中书 2
    write_gbk_file(
        &ws.lib_dir.join("03_真命中B.txt"),
        "第四章 追杀\n韩立冷笑道：杀人放火金腰带，修桥补路无尸骸。\n",
    );

    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();

    // 请求 page_limit = 2：必须自动跳过 01_假阳性.txt 并顺延补齐 02 与 03 两本真实命中
    let res = engine.search("杀人放火", 0, 2).unwrap();
    assert_eq!(res.hits.len(), 2);
    assert_eq!(res.total_matched_books, 2);
    assert_eq!(res.hits[0].relative_path, "02_真命中A.txt");
    assert_eq!(res.hits[1].relative_path, "03_真命中B.txt");
}

/// 附加测试 7：单字 Unigram 检索与多关键词 Aho-Corasick 联合高亮
#[test]
fn test_7_unigram_and_multi_keyword_search() {
    let ws = TempWorkspace::new("multi_keyword");
    write_utf8_file(
        &ws.lib_dir.join("凡人.txt"),
        "第十章 小绿瓶\n韩立小心翼翼收起掌天瓶，转身隐入密林。\n",
    );
    write_gbk_file(
        &ws.lib_dir.join("孤剑.txt"),
        "第一章 问剑\n唯有一柄铁剑陪伴他走过十年风雪。\n",
    );

    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();

    // 单字 Unigram 检索
    let single = engine.search("剑", 0, 10).unwrap();
    assert_eq!(single.total_matched_books, 1);
    assert_eq!(single.hits[0].relative_path, "孤剑.txt");

    // 空格分隔多关键词检索（Aho-Corasick 单次扫描 + 多区间高亮）
    let multi = engine.search("韩立 掌天瓶", 0, 10).unwrap();
    assert_eq!(multi.total_matched_books, 1);
    assert_eq!(multi.hits.len(), 1);
    let hit = &multi.hits[0];
    assert_eq!(hit.match_byte_ranges.len(), 2);
    assert_eq!(
        &hit.paragraph_text[hit.match_byte_ranges[0].0..hit.match_byte_ranges[0].1],
        "韩立"
    );
    assert_eq!(
        &hit.paragraph_text[hit.match_byte_ranges[1].0..hit.match_byte_ranges[1].1],
        "掌天瓶"
    );
}

/// 附加测试 8：首次建库分批断点续建 + 超阈值自动归并（Compaction）
#[test]
fn test_8_checkpoint_resume_and_auto_compaction() {
    let ws = TempWorkspace::new("checkpoint_compact");
    for i in 0..5 {
        write_utf8_file(
            &ws.lib_dir.join(format!("book_{i:02}.txt")),
            &format!(
                "第{}章 开端\n这是第{}本用于测试断点续建的秘典，特征码编号为令牌{}。\n",
                i + 1,
                i,
                i
            ),
        );
    }

    // 模拟每批 2 本，且在第 1 批（2 本）落盘检查点后进程强行中断
    let cfg = IndexConfig {
        batch_size: 2,
        compaction_threshold: 2,
    };
    let partial =
        NovelSearchEngine::build_partial_checkpoint(&ws.lib_dir, &ws.index_dir, cfg.clone(), 1)
            .unwrap();
    assert_eq!(partial.rescanned_books, 2);
    assert!(ws.index_dir.join(MANIFEST_FILE).exists());
    assert!(ws.index_dir.join(DELTA_FILE).exists());
    assert!(!ws.index_dir.join(DICT_FILE).exists());

    // 重新打开：必须自动识别已入库的 2 本（零重扫），仅续建剩余 3 本并生成完整主索引
    let (engine, resumed) =
        NovelSearchEngine::open_or_init_with_config(&ws.lib_dir, &ws.index_dir, cfg).unwrap();
    assert_eq!(resumed.unchanged_books, 2);
    assert_eq!(resumed.rescanned_books, 3);
    assert!(resumed.compacted);
    assert!(ws.index_dir.join(DICT_FILE).exists());
    assert!(ws.index_dir.join(POSTINGS_FILE).exists());
    assert_eq!(engine.delta_book_count(), 0);

    // 验证全部 5 本（前 2 本断点批次 + 后 3 本续建批次）均可搜索
    for i in 0..5 {
        let q = format!("令牌{i}");
        let res = engine.search(&q, 0, 10).unwrap();
        assert_eq!(res.total_matched_books, 1, "missing resumed book for {q}");
    }

    // 连续新增 3 本（超过 compaction_threshold = 2），验证自动触发 Compaction 并清空 delta 与墓碑
    for i in 5..8 {
        write_utf8_file(
            &ws.lib_dir.join(format!("book_{i:02}.txt")),
            &format!("第{}章 新增卷\n新增归并验证书特征码令牌{}。\n", i + 1, i),
        );
    }
    fs::remove_file(ws.lib_dir.join("book_00.txt")).unwrap();

    let compact_report = engine.sync_incremental().unwrap();
    assert_eq!(compact_report.added_books, 3);
    assert_eq!(compact_report.deleted_books, 1);
    assert!(compact_report.compacted);
    assert_eq!(engine.delta_book_count(), 0);
    assert_eq!(engine.deleted_count(), 0);

    // 验证归并后：已删 book_00 彻底清除，新增 book_05..07 全部进入主索引可查
    assert_eq!(
        engine.search("令牌0", 0, 10).unwrap().total_matched_books,
        0
    );
    for i in 1..8 {
        let q = format!("令牌{i}");
        assert_eq!(engine.search(&q, 0, 10).unwrap().total_matched_books, 1);
    }

    // 顺便验证 12KB 首中尾采样哈希与原文件一致性
    let p = ws.lib_dir.join("sample_large.txt");
    let mut f = File::create(&p).unwrap();
    f.write_all(&vec![b'A'; 20_000]).unwrap();
    drop(f);
    let h1 = compute_sample_hash(&p, 20_000).unwrap();
    let mut modified = vec![b'A'; 20_000];
    modified[10_000] = b'Z'; // 中部 4KB 区域内修改 1 字节
    fs::write(&p, &modified).unwrap();
    let h2 = compute_sample_hash(&p, 20_000).unwrap();
    assert_ne!(h1, h2);
}

#[test]
fn pagination_counts_verified_hits_and_reuses_filtered_results() {
    let ws = TempWorkspace::new("verified_paging");
    write_utf8_file(
        &ws.lib_dir.join("00_false.txt"),
        "第一章 测试\n这里杀人。牧人放羊。夜晚放火。\n",
    );
    for i in 1..=41 {
        write_utf8_file(
            &ws.lib_dir.join(format!("{i:02}_hit.txt")),
            "第一章 测试\n魔道修士杀人放火，终究受到惩罚。\n",
        );
    }
    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    let first = engine.search("杀人放火", 0, 40).unwrap();
    let second = engine.search("杀人放火", 40, 40).unwrap();
    assert_eq!(
        (first.total_matched_books, second.total_matched_books),
        (41, 41)
    );
    assert_eq!((first.hits.len(), second.hits.len()), (40, 1));
    assert!(!first
        .hits
        .iter()
        .any(|hit| hit.book_id == second.hits[0].book_id));
    assert_eq!(
        engine.search("杀人放火", 0, 0).unwrap().total_matched_books,
        41
    );
    let outside = engine.search("杀人放火", 1000, 40).unwrap();
    assert_eq!(outside.total_matched_books, 41);
    assert!(outside.hits.is_empty());
    let allowed: roaring::RoaringBitmap = first.hits.iter().take(3).map(|h| h.book_id).collect();
    let filtered = engine
        .search_filtered("杀人放火", 0, 40, Some(&allowed))
        .unwrap();
    assert_eq!(filtered.total_matched_books, 3);
    assert_eq!(filtered.hits.len(), 3);
    assert_eq!(
        engine
            .search("杀人放火", 40, 40)
            .unwrap()
            .total_matched_books,
        41
    );
}

#[test]
fn overlapping_and_nested_terms_match_utf8_and_gb18030() {
    let ws = TempWorkspace::new("overlapping_terms");
    let text = "第一章 出发\n主角第一次来到修仙界，准备开始新的生活。\n";
    write_utf8_file(&ws.lib_dir.join("utf8.txt"), text);
    write_gbk_file(&ws.lib_dir.join("gb18030.txt"), text);
    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    for query in ["修仙 仙界", "修仙 修仙界", "修仙界 修仙"] {
        let result = engine.search(query, 0, 40).unwrap();
        assert_eq!(result.total_matched_books, 2, "{query}");
        assert_eq!(result.hits.len(), 2, "{query}");
        for hit in result.hits {
            assert_eq!(hit.match_byte_ranges.len(), 2);
            for (start, end) in hit.match_byte_ranges {
                assert!(query.contains(&hit.paragraph_text[start..end]));
            }
        }
    }
}

#[test]
fn unsampled_equal_length_edit_updates_content_and_preserves_identity() {
    let ws = TempWorkspace::new("sample_gap");
    let path = ws.lib_dir.join("novel.txt");
    let mut text = vec![b'a'; 30_000];
    text[6000..6006].copy_from_slice("玄星".as_bytes());
    fs::write(&path, &text).unwrap();
    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    let old = engine.manifest_snapshot().books[0].clone();
    assert_eq!(engine.search("玄星", 0, 40).unwrap().hits.len(), 1);
    text[6000..6006].copy_from_slice("灵月".as_bytes());
    fs::write(&path, &text).unwrap();
    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(old.mtime_sec as u64 + 5))
        .unwrap();
    let report = engine.sync_incremental().unwrap();
    assert_eq!(report.modified_books, 1);
    assert_eq!(report.false_modified_books, 0);
    assert_eq!(engine.search("灵月", 0, 40).unwrap().hits.len(), 1);
    assert_eq!(engine.search("玄星", 0, 40).unwrap().hits.len(), 0);
    let new = engine.manifest_snapshot().books[0].clone();
    assert_eq!(new.stable_book_id, old.stable_book_id);
    assert_ne!(new.book_id, old.book_id);
    drop(engine);
    let (reopened, report) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(report.rescanned_books, 0);
    assert_eq!(
        reopened.manifest_snapshot().books[0].stable_book_id,
        old.stable_book_id
    );
    assert_eq!(reopened.search("灵月", 0, 40).unwrap().hits.len(), 1);
}

#[test]
fn legacy_index_opens_without_rescan_and_upgrades_when_modified() {
    let ws = TempWorkspace::new("legacy_index");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy_index");
    for file in fs::read_dir(&fixture).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), ws.index_dir.join(file.file_name())).unwrap();
    }
    let path = ws.lib_dir.join("legacy.txt");
    write_utf8_file(&path, "第一章 旧版\n主角在青山脚下开启修仙生涯。\n");
    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    let old_manifest = fs::read(ws.index_dir.join(MANIFEST_FILE)).unwrap();
    let (engine, report) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    assert_eq!(report.rescanned_books, 0);
    assert_eq!(engine.manifest_snapshot().books[0].stable_book_id, 0);
    assert_eq!(engine.manifest_snapshot().books[0].content_hash, None);
    assert_eq!(engine.search("青山", 0, 40).unwrap().hits.len(), 1);
    assert_eq!(
        fs::read(ws.index_dir.join(MANIFEST_FILE)).unwrap(),
        old_manifest
    );
    write_utf8_file(
        &path,
        "第一章 旧版\n主角在青山脚下开启修仙生涯。\n第二章 新版\n新的历练开始了。\n",
    );
    assert_eq!(engine.sync_incremental().unwrap().modified_books, 1);
    let saved = load_manifest(&ws.index_dir.join(MANIFEST_FILE)).unwrap();
    assert_eq!(saved.books[0].stable_book_id, 0);
    assert!(saved.books[0].content_hash.is_some());
    assert_eq!(engine.search("新的历练", 0, 40).unwrap().hits.len(), 1);
}

#[test]
fn equal_size_edits_within_one_second_are_detected() {
    let ws = TempWorkspace::new("nanosecond_change");
    let path = ws.lib_dir.join("book.txt");
    write_utf8_file(&path, "第一章 初始\n主角获得玄星秘法，从此开始修炼。\n");
    let time = UNIX_EPOCH + Duration::new(1_700_000_000, 100_000_000);
    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    let (engine, _) = NovelSearchEngine::open_or_init(&ws.lib_dir, &ws.index_dir).unwrap();
    write_utf8_file(&path, "第一章 初始\n主角获得灵月秘法，从此开始修炼。\n");
    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::new(1_700_000_000, 200_000_000))
        .unwrap();
    assert_eq!(engine.sync_incremental().unwrap().modified_books, 1);
    assert_eq!(engine.search("灵月", 0, 20).unwrap().hits.len(), 1);
    assert_eq!(engine.search("玄星", 0, 20).unwrap().hits.len(), 0);
}
