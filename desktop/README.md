# 青简桌面应用

Tauri 2 单进程 Windows 应用，界面使用 React 和 TypeScript，搜索与解析由 `../novel-search/` 提供。

从仓库根目录运行：

```powershell
npm ci --prefix desktop
npm run build --prefix desktop
cargo build --release --locked --manifest-path desktop/src-tauri/Cargo.toml
```

构建脚本生成页面、PDF.js 资源及语阅脚本，Rust 编译将其嵌入程序。

功能见 [项目说明](../README.md)，检查命令见 [开发说明](../docs/DEVELOPMENT.md)，模型与个人数据位置见 [本地资源说明](../docs/LOCAL-ASSETS.md)。
