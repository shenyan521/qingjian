# 青简项目约定

青简是 Windows x86_64 本地书库搜索与阅读器，使用 Rust、Tauri 2、React 和 TypeScript。

## 模块

- `desktop/src/`：前端界面与阅读交互。
- `desktop/src-tauri/src/main.rs`：桌面入口；同目录管理书库、接口和语义搜索。
- `novel-search/`：独立 Rust 搜索与格式解析库。
- `vendor/yuyue/reader/`：修改后的第三方阅读器，保留原始许可与版权。
- `desktop/tests/` 与 `novel-search/tests/`：按模块放置测试。
- `docs/`：开发与使用文档。

## 修改与验证

先阅读相关模块与当前改动。业务逻辑留在所属模块，仅将多模块共用能力抽取为共享实现。保留已有环境变量、数据格式、书籍身份及个人记录的兼容契约。

Rust 使用 rustfmt 和 Clippy，前端执行 TypeScript 检查。测试覆盖具体行为与回归风险，避免重复测试或仅验证第三方库。使用合成书籍和固定夹具，避免读取或上传个人书库。

根目录的构建、格式与测试命令见 `docs/DEVELOPMENT.md`。首次桌面 Rust 编译前执行 `npm ci --prefix desktop` 和 `npm run build --prefix desktop`。

文档与行为同步更新，第三方声明维护在 `THIRD-PARTY-NOTICES.md`。提交采用 `feat(module): ...`、`fix(module): ...`、`chore(module): ...` 等约定。
