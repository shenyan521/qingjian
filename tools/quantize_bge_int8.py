"""Optional offline helper: quantize bge-small-zh-v1.5 ONNX (FP32 ~90MB) to INT8 (~24MB).

Usage:
    py -3.12 tools/quantize_bge_int8.py

Requires `onnxruntime` (with quantization module) installed in Python.
Once generated, Qingjian's Rust semantic engine automatically prefers `model_int8.onnx`
over `model_optimized.onnx` and unloads it after 60 seconds of idle time.
"""
from pathlib import Path
import sys


def main() -> int:
    root = Path(__file__).resolve().parents[1]
    snapshots = (
        root
        / "完整版5.0搜索工具_(密码_TSF5)"
        / "models"
        / "models--Qdrant--bge-small-zh-v1.5"
        / "snapshots"
    )
    src = next(snapshots.glob("*/model_optimized.onnx"), None)
    if not src:
        print(f"未找到 model_optimized.onnx：{snapshots}", file=sys.stderr)
        return 1
    dst = src.with_name("model_int8.onnx")

    try:
        from onnxruntime.quantization import QuantType, quantize_dynamic
    except ImportError:
        print("当前 Python 环境未安装 onnxruntime.quantization，请先执行: pip install onnxruntime", file=sys.stderr)
        return 2

    print(f"正在量化 {src} -> {dst} ...")
    quantize_dynamic(
        model_input=str(src),
        model_output=str(dst),
        weight_type=QuantType.QInt8,
    )
    print(f"完成：{src.stat().st_size / 1048576:.2f} MiB -> {dst.stat().st_size / 1048576:.2f} MiB")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
