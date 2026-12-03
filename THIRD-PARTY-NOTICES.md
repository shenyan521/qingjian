# 第三方组件

青简采用 GPL-3.0-only，完整许可见根目录 `LICENSE`。

| 组件 | 用途 | 许可与源码位置 |
| --- | --- | --- |
| 语阅 Yuyue | HTML 分页、排版、选择、高亮与定位 | GPL-3.0-only；修改源码在 `vendor/yuyue/reader/`，原始声明在 `vendor/yuyue/LICENSE`、`vendor/yuyue/NOTICE` |
| Mozilla PDF.js / pdfjs-dist | PDF 渲染、文本层、查找和目录 | Apache-2.0；见 `licenses/pdfjs-dist-LICENSE`，字体、CMap、WASM 原始许可随对应资源复制 |
| React / React DOM | 书库与阅读界面 | MIT；见 `licenses/react-LICENSE`、`licenses/react-dom-LICENSE` |
| Lucide React | 图标 | ISC，含原 Feather MIT 声明；见 `licenses/lucide-react-LICENSE` |
| windows-sys | Windows Shell 与原生接口绑定 | MIT OR Apache-2.0；见 `licenses/windows-sys-license-mit`、`licenses/windows-sys-license-apache-2.0` |
| tempfile | 临时会话与测试目录 | MIT OR Apache-2.0；见 `licenses/tempfile-LICENSE-MIT`、`licenses/tempfile-LICENSE-APACHE` |
| Tauri 与其他 Rust 依赖 | 窗口、本地接口、全文索引与解析 | 各组件采用各自许可，版本见 `desktop/src-tauri/Cargo.lock` 与 `novel-search/Cargo.lock` |

语阅来源为 `inokoru/yuyue`。本仓库保留所使用的阅读器、设计令牌和开发文件；青简修改了连续滚动、布局、定位、标记与样式，保留原始版权与许可。

可选 ONNX Runtime、BGE 模型、本地书籍与向量数据由使用者按来源分别取得并遵守对应许可。
