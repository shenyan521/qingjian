# 青简 Qingjian

Windows 本地书库搜索与阅读器。使用 Rust、Tauri 2、React 和 TypeScript，在一个桌面进程内完成书库索引、全文检索与多格式阅读。当前源码版本为 **2.1.0**。

## 下载使用

打开 [Releases](https://github.com/shenyan521/qingjian/releases/latest) 下载 Windows x64 版本：

- **安装版 `Qingjian_2.1.0_x64-setup.exe`**：双击安装，完成后从桌面或开始菜单打开青简。
- **免安装单文件 `Qingjian_2.1.0_x64-portable.exe`**：下载后双击运行。
- **完整便携包 `Qingjian_2.1.0_x64-portable.zip`**：解压后运行其中的青简，包内附带许可证和第三方声明。

日常使用无需安装 Rust、Node.js 或 Python。

## 功能

- 书名、正文与综合搜索，支持精确短语、排除词、事件顺序、场景邻近和全书共现。
- 智能分词、同义词扩展与相关性排序，可筛除玩梗、假设、否定等上下文中的命中。
- 按目录、格式、字数、标签筛选，查看命中片段；支持分页与全部结果滚动显示。
- 支持 TXT、EPUB、PDF、DOCX、DOC、WPS、WPT、ODT、HTML、Markdown、RTF、FB2 及 ZIP 包内书籍。
- 收藏、笔记、书签、阅读进度、分页与连续章节滚动、字体及排版设置。
- 可单独拖入书籍阅读；索引与阅读记录保存在本地，原书保持只读。
- 可选本地语义搜索：发现 ONNX Runtime 与 BGE 模型后按需加载，空闲 60 秒后释放模型。

## 项目结构

| 路径 | 职责 |
| --- | --- |
| `desktop/src/` | React 书库界面、筛选、设置与阅读器 |
| `desktop/src-tauri/src/main.rs` | 桌面启动入口、窗口与模式选择 |
| `desktop/src-tauri/src/` | 书库管理、本地接口、元数据与语义搜索 |
| `novel-search/src/` | Rust 全文索引、增量更新、查询与格式解析 |
| `desktop/tests/`、`novel-search/tests/` | 模块测试与人工验收辅助脚本 |
| `vendor/yuyue/reader/` | 修改后的语阅阅读器源码及开发文件 |
| `tools/` | 可选模型处理工具 |
| `docs/` | 开发、构建与本地资源说明 |
| `licenses/` | 第三方许可证副本 |

## 构建

目标平台为 **Windows x86_64**。需要 Node.js **20.19+（20.x）或 22.12 及以上版本**、npm、稳定版 Rust，以及 Tauri Windows 构建所需的 C++ 工具链和 Windows SDK；运行时使用 Microsoft Edge WebView2。

从仓库根目录执行：

```powershell
npm ci --prefix desktop
npm run build --prefix desktop
cargo build --release --locked --manifest-path desktop/src-tauri/Cargo.toml
```

生成程序位于 `desktop/src-tauri/target/release/qingjian.exe`。前端构建同时生成 PDF.js 静态资源和语阅脚本，必须先于 Rust 桌面构建执行。

制作中文 Windows 安装包：

```powershell
npm run bundle:windows --prefix desktop
```

该命令自动构建前端及 Rust 应用，安装包输出到 `desktop/src-tauri/target/release/bundle/nsis/`。

首次运行选择书库模式或阅读模式。阅读模式可拖入单个文件，书库模式选择本地书籍目录。验证命令见 [开发说明](docs/DEVELOPMENT.md)。

## 本地数据与可选资源

公开源码包含构建与测试所需文件。个人书籍、阅读记录、生成索引、旧程序包和模型权重由本机管理，Git 忽略规则将它们排除。

全文检索与常规阅读无需模型。可选语义模式的资源布局、元数据与兼容环境变量见 [本地资源说明](docs/LOCAL-ASSETS.md)。

## 许可证

项目采用 [GPL-3.0-only](LICENSE)。语阅保留原始版权与许可；其他组件见 [第三方说明](THIRD-PARTY-NOTICES.md)。
