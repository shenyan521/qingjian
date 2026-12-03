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
