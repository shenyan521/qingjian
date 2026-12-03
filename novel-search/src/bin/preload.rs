use novel_search::NovelSearchEngine;
use std::env;
use std::path::PathBuf;
use std::process;

fn main() {
    let mut args = env::args_os().skip(1);
    let Some(root) = args.next().map(PathBuf::from) else {
        eprintln!("用法: preload <书库根目录> [索引输出目录]");
        process::exit(2);
    };
    let index_dir = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("青简数据").join("search_index"));

    println!("正在构建/增量同步青简全文索引...");
    println!("  书库目录: {}", root.display());
    println!("  索引目录: {}", index_dir.display());

    match NovelSearchEngine::open_or_init(&root, &index_dir) {
        Ok((engine, report)) => {
            let books = engine.manifest_snapshot().books;
            let err_count = books.iter().filter(|b| !b.error.is_empty()).count();
            println!(
                "完成: 目录见书 {} | 清单总计 {} 本 | 新增/重扫 {} | 虚改过滤 {} | 改名复用 {} | 失败 {} | 耗时 {:.1} ms",
                report.total_files_seen,
                books.len(),
                report.rescanned_books,
                report.false_modified_books,
                report.renamed_books,
                err_count,
                report.elapsed_ms
            );
        }
        Err(e) => {
            eprintln!("索引同步失败: {e:#}");
            process::exit(1);
        }
    }
}
