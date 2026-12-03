# 本地数据与可选语义资源

## 书库与个人记录

书库模式使用选定的目录，默认在其中的 `青简数据/` 保存索引、收藏、书签、阅读进度和设置。阅读模式拖入文件时使用临时会话，原书保持只读。

开发或隔离验收可使用现有环境变量：

| 变量 | 作用 |
| --- | --- |
| `TSF_LIBRARY_ROOT` | 指定书库根目录 |
| `TSF_PROFILE` | 指定书库数据与个人记录目录 |
| `TSF_CONFIG_DIR` | 指定应用配置目录 |
| `TSF_WINDOW_TITLE` | 指定窗口标题 |

这些名称为兼容接口，保留原拼写。

## 可选语义搜索

常规书名、正文搜索与阅读无需模型。需要语义检索时，可在书库附近放置以下资源：

```text
书库目录/
  semantic/
    onnxruntime.dll
    model_int8.onnx
    tokenizer.json
```

模型为 `bge-small-zh-v1.5`，支持 `model_int8.onnx`、`model_quantized.onnx`、`model_optimized.onnx` 或 `model.onnx`，按该顺序选择。`models/bge-small-zh-v1.5/`、`models/int8/` 与现有 Qdrant 模型快照目录也在发现范围内。

模型按需加载，空闲 60 秒后释放。模型及 ONNX Runtime 需要按各自来源获取并遵守对应许可。

## 旧版元数据兼容

程序可复用附近的 `books_app.jsonl` 或 `data/books_app.jsonl`，加载简介和标签。可选向量资产为 `data/cache/book_vecs.f32.npy`、`sample_vecs.f32.npy` 和 `sample_owner.npy`。

已有 TSF 数据目录和 `_青简/` 仍在兼容路径范围内；本地数据不随公开源码提供。`tools/quantize_bge_int8.py` 面向现有 TSF 模型快照目录，需要单独安装 Python 和带量化模块的 `onnxruntime`。
