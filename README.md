# 行鹤输入法 XHIM

行鹤（XHIM）是用 Rust 编写的离线输入法引擎，支持小鹤双拼和英文混打。输入 `woysaixpddma` 可以得到「我用AI写代码」。同一组按键 `ai`，接在「我」后面首选「爱」，接在「生成式」后面首选「AI」。

从 [GitHub Releases](https://github.com/jinglekang/xhim/releases/latest) 下载 [Windows x64 安装包](docs/WINDOWS.md#安装)或 [Ubuntu 和 Arch Linux 的 Fcitx 5 安装包](docs/FCITX.md#安装)。安装包已包含离线模型，两端共用 Rust 输入引擎，支持分步选词和本地学习。

## 快速开始

从源码运行需安装 Rust 稳定版、Cargo 和 curl，Windows 使用 MSVC 工具链。在仓库根目录获取配套模型并查询候选。

```powershell
cargo xhim fetch-model
cargo xhim query woysaixpddma
```

`fetch-model` 按[模型清单](model/manifest.json)下载并校验权重、词典和排序器。已校验的文件可离线复用。若已有文件与清单不符，命令会停止并保留本地文件。使用[自行训练的模型](docs/TRAINING.md)时跳过下载。

运行 `cargo xhim package` 可构建当前平台的安装包，产物位于 `release/`。构建依赖和使用方法见 [Windows MSI](docs/WINDOWS.md#从源码打包) 和 [Linux Fcitx 5](docs/FCITX.md#构建)。

Windows 测试台的「候选分析」页可查看候选排名、切分和解码耗时。「输入体验」页可直接试打，无需安装系统输入法。解码在本机完成，无需 Python 或网络连接。

```powershell
cargo run --locked --profile workbench -p xhim-workbench
```

## 文档

[测试台手册](docs/WORKBENCH.md) · [训练指南](docs/TRAINING.md) · [GitHub 发布](docs/RELEASE.md) · [语料与许可](docs/SOURCES.md) · [自动化测试与评测基线](docs/BENCHMARKS.md) · [路线图](docs/ROADMAP.md)
