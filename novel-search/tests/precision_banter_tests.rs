use encoding_rs::GB18030;
use novel_search::{
    BanterFilterMode, ExclusionStrictness, HitRealityKind, NovelSearchEngine, ProximityMode,
    SearchOptions,
};
use roaring::RoaringBitmap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempLib {
    root: PathBuf,
    lib_dir: PathBuf,
    index_dir: PathBuf,
}

impl TempLib {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "novel_precision_{tag}_{}_{}_{}",
            std::process::id(),
            seq,
            stamp
        ));
        let lib_dir = root.join("books");
        let index_dir = root.join("index");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&index_dir).unwrap();
        Self {
            root,
            lib_dir,
            index_dir,
        }
    }

    fn write_utf8(&self, name: &str, text: &str) {
        fs::write(self.lib_dir.join(name), text.as_bytes()).unwrap();
    }

    fn write_gb18030(&self, name: &str, text: &str) {
        let (encoded, _, _) = GB18030.encode(text);
        fs::write(self.lib_dir.join(name), encoded.as_ref()).unwrap();
    }
}

impl Drop for TempLib {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn quoted_exact_phrase_proximity_and_order_constraints_work_precisely() {
    let env = TempLib::new("exact_proximity_order");
    let filler = "平静的旅途继续向前推进，沿途山水如画，众人一路无话。".repeat(40);

    // 书 1：同段按顺序发生（救下 -> 赏金 -> 出卖），且含带空格的精确短语
    env.write_utf8(
        "真实顺序.txt",
        "第一章 恩怨\n那晚林默拼死救下了苏明，却没想到三天后苏明为了官府 赏金亲手出卖了他。\n",
    );
    // 书 2：顺序颠倒（先出卖 -> 后救下）
    env.write_utf8(
        "顺序颠倒.txt",
        "第一章 反转\n苏明起初为了赏金出卖了林默，后来心生愧疚又拼死救下了林默。\n",
    );
    // 书 3：多词散落在相距甚远的两章（非同一场景）
    env.write_utf8(
        "全书散落.txt",
        &format!(
            "第一章 偶遇\n林默顺手救下了一只受伤的白鹤。\n{filler}\n第二十章 悬赏\n城墙上贴着高额赏金的告示。\n{filler}\n第五十章 谣言\n远处港口发生了商人相互出卖的事件。\n"
        ),
    );

    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    let opts = SearchOptions::default();

    // 1. 引号保留内部空格与精确字面顺序
    let phrase = engine
        .search_advanced(r#""官府 赏金""#, 0, 10, None, &opts)
        .unwrap();
    assert_eq!(phrase.total_matched_books, 1);
    assert!(phrase.hits[0].relative_path.contains("真实顺序"));

    // 2. 默认场景邻近：排除全书散落，仅命中同场景的两本
    let scene = engine
        .search_advanced("救下 赏金 出卖", 0, 10, None, &opts)
        .unwrap();
    assert_eq!(scene.total_matched_books, 2);
    assert!(scene
        .hits
        .iter()
        .all(|h| !h.relative_path.contains("全书散落")));

    // 3. 切到全书共现：可命中跨章散落
    let whole = engine
        .search_advanced(
            "救下 赏金 出卖",
            0,
            10,
            None,
            &SearchOptions {
                proximity_mode: ProximityMode::WholeBook,
                ..opts.clone()
            },
        )
        .unwrap();
    assert_eq!(whole.total_matched_books, 3);

    // 4. 顺序约束 `救下 >> 赏金 >> 出卖`：精准区分先救后卖与先卖后救
    let ordered = engine
        .search_advanced("救下 >> 赏金 >> 出卖", 0, 10, None, &opts)
        .unwrap();
    assert_eq!(ordered.total_matched_books, 1);
    assert!(ordered.hits[0].relative_path.contains("真实顺序"));

    // 5. 自定义紧凑窗口 `~12`
    let tight = engine
        .search_advanced("赏金 ~12 出卖", 0, 10, None, &opts)
        .unwrap();
    assert_eq!(tight.total_matched_books, 2);
}

#[test]
fn anti_banter_filters_jokes_metaphor_irrealis_and_author_notes_without_killing_real_plot() {
    let env = TempLib::new("anti_banter_matrix");

    // 1. 仅对话吐槽玩梗 -> 折叠
    env.write_utf8(
        "对话吐槽.txt",
        "第一章 日常\n“得了吧，你以为这是什么触手调教的里番剧情啊？”林默翻了个白眼，没好气地吐槽道。\n",
    );
    // 2. 仅括号心理吐槽 -> 折叠
    env.write_utf8(
        "心理吐槽.txt",
        "第一章 合同\n他盯着桌上的契约，内心疯狂吐槽：（这该不会是触手怪套路吧？）\n",
    );
    // 3. 仅比喻（喻体为触手）-> 折叠
    env.write_utf8(
        "比喻修辞.txt",
        "第一章 黑雾\n漆黑的浓雾缠绕在脚踝上，简直像触手一样冰冷黏腻。\n",
    );
    // 4. 仅担心假设未发生 -> 折叠
    env.write_utf8(
        "假设担忧.txt",
        "第一章 噩梦\n他一直担心地下城里会冒出触手怪物，昨晚还做梦梦见被追赶。\n",
    );
    // 5. 仅明确否定 -> 折叠
    env.write_utf8(
        "明确否定.txt",
        "第一章 声明\n“放心吧，这座遗迹里绝不会有什么触手。”向导肯定地摇了摇头。\n",
    );
    // 6. 仅作者 PS 推书 -> 彻底丢弃（既非命中也不进折叠区）
    env.write_utf8(
        "作者推书.txt",
        "第一章 结尾\n主角安稳睡去。\nPS：推一本基友新书，触手+深渊冒险，欢迎去支持！\n",
    );
    // 7. 真实叙事主体（触手作主语被比作铁链，非喻体）-> 保留命中
    env.write_utf8(
        "真实叙事.txt",
        "第一章 深渊\n幽暗池水中猛然窜出数条粗壮的触手，像铁链一样死死缠住了他的脚踝。\n\n第二章 逃脱\n他挥剑斩断了面前的触手，鲜血溅满石壁。\n",
    );
    // 8. 实情对话陈述 -> 保留命中
    env.write_utf8(
        "实情对话.txt",
        "第一章 供述\n“没错，昨晚袭击哨塔的正是深渊触手。”守卫队长沉声证实。\n",
    );
    // 9. 首章先吐槽、后章真发生 -> 多点扫描不能在第一章停死，必须正确捞回第二章真实叙事！
    env.write_utf8(
        "先吐槽后真发生.txt",
        "第一章 玩笑\n“哈哈，你以为洞里有触手吗？”他打趣道。\n\n第二章 遭遇\n话音未落，潮湿的石缝中真的伸出了滑腻的触手将火把卷走。\n",
    );

    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    let opts = SearchOptions::default();

    let res = engine.search_advanced("触手", 0, 20, None, &opts).unwrap();
    let names: Vec<&str> = res.hits.iter().map(|h| h.relative_path.as_str()).collect();
    assert_eq!(res.total_matched_books, 3, "got real hits: {names:?}");
    assert!(names.iter().any(|n| n.contains("真实叙事")));
    assert!(names.iter().any(|n| n.contains("实情对话")));
    assert!(names.iter().any(|n| n.contains("先吐槽后真发生")));

    // 真实叙事两章命中应保留多条证据，且排名高于单条实情对话
    assert!(res.hits[0].relative_path.contains("真实叙事"));
    assert_eq!(res.hits[0].snippets.len(), 2);
    assert_eq!(res.hits[0].best_reality, HitRealityKind::Narration);

    // 先吐槽后真发生的预览片段必须是第二章的真实叙事，而不是第一章的吐槽
    let rescued = res
        .hits
        .iter()
        .find(|h| h.relative_path.contains("先吐槽后真发生"))
        .unwrap();
    assert_eq!(rescued.best_reality, HitRealityKind::Narration);
    assert!(rescued.snippets[0]
        .paragraph_text
        .contains("石缝中真的伸出了"));

    // 5 本吐槽/比喻/假设/否定应进入折叠区；作者推书彻底丢弃不占折叠数
    assert_eq!(res.folded_banter_books, 5);
    let folded = engine
        .search_advanced(
            "触手",
            0,
            20,
            None,
            &SearchOptions {
                show_folded_banter: true,
                ..opts.clone()
            },
        )
        .unwrap();
    assert_eq!(folded.total_matched_books, 5);
    assert!(folded
        .hits
        .iter()
        .all(|h| h.folded_banter && !h.relative_path.contains("作者推书")));

    // 关闭过滤吐槽（严格字面）：可找回全部 9 本（含台词与作者注）
    let literal = engine
        .search_advanced(
            "触手",
            0,
            20,
            None,
            &SearchOptions {
                banter_mode: BanterFilterMode::IncludeAll,
                ..opts
            },
        )
        .unwrap();
    assert_eq!(literal.total_matched_books, 9);
    assert_eq!(literal.folded_banter_books, 0);
}

#[test]
fn gb18030_and_exclusions_respect_anti_banter_and_double_negation() {
    let env = TempLib::new("gbk_and_exclusions");

    // GB18030 编码书：只有吐槽，没有真背叛
    env.write_gb18030(
        "吐槽书_gbk.txt",
        "第一章 闲聊\n“你以为我会背叛兄弟吗？开什么玩笑！”他哈哈大笑地调侃道。\n",
    );
    // GB18030 编码书：同段前半句否定、后半句真实发生，且含双重否定对话
    env.write_gb18030(
        "真实书_gbk.txt",
        "第一章 变故\n他从未想过会遭到背叛，但今夜师兄真的背叛了整个宗门。\n\n第二章 对峙\n“为了活命，我不得不背叛你们。”师兄冷声说道。\n",
    );

    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    let opts = SearchOptions::default();

    let res = engine.search_advanced("背叛", 0, 10, None, &opts).unwrap();
    assert_eq!(res.total_matched_books, 1);
    assert_eq!(res.folded_banter_books, 1);
    assert!(res.hits[0].relative_path.contains("真实书_gbk"));
    assert_eq!(res.hits[0].snippets.len(), 2);

    // 排除词测试：PlotOnly 仅排除真实书，不误杀吐槽书；Literal 两本都排除
    let mut all_ids = RoaringBitmap::new();
    for b in engine.manifest_snapshot().books {
        all_ids.insert(b.book_id);
    }
    let plot_excl = engine
        .find_exclusion_matches("背叛", ExclusionStrictness::PlotOnly, &all_ids)
        .unwrap();
    assert_eq!(plot_excl.len(), 1);

    let lit_excl = engine
        .find_exclusion_matches("背叛", ExclusionStrictness::Literal, &all_ids)
        .unwrap();
    assert_eq!(lit_excl.len(), 2);
}

#[test]
fn candidate_passage_extractor_skips_author_notes_and_banter() {
    let env = TempLib::new("passage_extractor");
    env.write_utf8(
        "混合正文.txt",
        "第一章 初见\nPS：推一本基友新书，主角拥有各种离奇外挂，求月票求收藏求订阅！\n“得了吧，你以为这是什么里番触手剧情啊？”他翻了个白眼没好气地吐槽道。\n暴雨倾盆而下，林默背起昏迷的陌生剑客穿过泥泞的山道，在破庙里点燃篝火为他疗伤。\n\n第二章 变故\n天亮后官府追兵突然包围破庙，原来那名剑客早已为了悬赏银两暗中告密。\n",
    );
    let (engine, _) = NovelSearchEngine::open_or_init(&env.lib_dir, &env.index_dir).unwrap();
    let book_id = engine.manifest_snapshot().books[0].book_id;
    let passages = engine.extract_book_candidate_passages(book_id, 6, true);
    assert!(!passages.is_empty());
    assert!(passages
        .iter()
        .all(|p| !p.text.contains("求月票") && !p.text.contains("吐槽道")));
    assert!(passages
        .iter()
        .any(|p| p.text.contains("暴雨倾盆而下") || p.text.contains("官府追兵")));
}
