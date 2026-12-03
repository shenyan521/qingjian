# 构建与验证

在仓库根目录执行。前端依赖由 `desktop/package-lock.json` 固定，Rust 依赖分别由两个 crate 的 `Cargo.lock` 固定。

## 安装与资源生成

```powershell
npm ci --prefix desktop
npm run build --prefix desktop
```

`desktop/scripts/build.mjs` 从 `pdfjs-dist` 复制 CMap、字体和 WASM，并构建 React 页面与 `vendor/yuyue/reader/src/`。输出为 `desktop/dist/`、`desktop/reader-dist/` 与 `desktop/public/pdfjs/`，均由构建生成。

## 格式与静态检查

```powershell
cargo fmt --manifest-path novel-search/Cargo.toml -- --check
cargo fmt --manifest-path desktop/src-tauri/Cargo.toml -- --check
cargo clippy --locked --manifest-path novel-search/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
npm run typecheck --prefix desktop
```

## 测试

```powershell
# 核心索引与多格式解析
cargo test --locked --manifest-path novel-search/Cargo.toml

# 桌面书库与本地接口
cargo test --locked --manifest-path desktop/src-tauri/Cargo.toml

# 前端状态、搜索结果与阅读器交互
npm test --prefix desktop
```

Rust 测试使用临时合成书籍和固定夹具，前端测试通过 Node.js 执行。`desktop/tests/` 中的 Python 文件是按需运行的人工验收辅助工具；应用构建和使用无需 Python。

## 发布构建

```powershell
npm run build --prefix desktop
cargo build --release --locked --manifest-path desktop/src-tauri/Cargo.toml
```

生成 `desktop/src-tauri/target/release/qingjian.exe`。资源在编译时嵌入，发布程序时保留对应源码、项目许可证和第三方许可说明。

## Windows 安装包与 Releases

```powershell
npm run bundle:windows --prefix desktop
```

该命令通过固定版本的 Tauri CLI 自动生成前端，再编译并制作 NSIS 安装包，输出位于 `desktop/src-tauri/target/release/bundle/nsis/`。安装界面使用简体中文，安装到当前用户目录，包含项目许可证和第三方声明。系统缺少 WebView2 时，安装器会下载并安装微软运行时。

发布时将安装包命名为 `Qingjian_<版本>_x64-setup.exe`，单文件程序命名为 `Qingjian_<版本>_x64-portable.exe`。完整便携 ZIP 包含程序、`LICENSE`、`THIRD-PARTY-NOTICES.md` 和 `licenses/`。GitHub Release 标签与源码提交保持对应。

青简软件版本统一为 **0.01**，用于界面、下载文件名、Release 标签 `v0.01` 和 Windows 已安装应用的版本显示。青简的 Cargo、npm、Tauri 项目配置及 Windows 数字版本使用格式要求的 `0.0.1`。搜索库与第三方依赖保留各自版本。
