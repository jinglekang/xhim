# 行鹤输入法 XHIM

行鹤（XHIM）是用 Rust 编写的离线输入法引擎，支持小鹤双拼和英文混打。输入 `woysaixpddma` 可以得到「我用AI写代码」。同一组按键 `ai`，接在「我」后面首选「爱」，接在「生成式」后面首选「AI」。

Windows x64 可双击 MSI [安装原生输入法预览版](docs/WINDOWS.md#安装)。调试候选和复测错例可使用独立的[测试台](docs/WORKBENCH.md)。

## 快速开始

安装 Rust 稳定版和 Cargo，Windows 使用 MSVC 工具链。仓库不包含模型权重和生成的词典。请将同一轮训练导出的三个文件放入 `model/`，或按[训练指南](docs/TRAINING.md)从零训练。

```text
model/
├── lm.int8.safetensors
├── lexicon.json
└── rank.json
```

在仓库根目录查询候选，输出依次为名次、候选文字、按键切分和匹配方式。

```powershell
cargo xhim query woysaixpddma
```

在 Windows x64 上运行 `cargo xhim package` 可[构建安装包](docs/WINDOWS.md#从源码打包)，生成的 MSI 位于 `release/`。

Windows 测试台的「候选分析」页可查看候选排名、切分和解码耗时。「输入体验」页可直接试打，无需安装系统输入法。解码在本机完成，无需 Python 或网络连接。

```powershell
cargo run --locked --profile workbench -p xhim-workbench
```

## 文档

[测试台手册](docs/WORKBENCH.md) · [训练指南](docs/TRAINING.md) · [语料与许可](docs/SOURCES.md) · [自动化测试与评测基线](docs/BENCHMARKS.md) · [路线图](docs/ROADMAP.md)
