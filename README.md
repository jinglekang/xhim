# 行鹤输入法 XHIM

行鹤（XingHe Input Method）是离线小鹤双拼与中英混打项目。现阶段提供 Rust 解码核心、原生桌面测试台和从零训练流程。正式 Windows 输入法尚未接入 TSF。

## 快速开始

已有模型时，在仓库根目录用 Rust 稳定版和 Cargo 启动 [CPUI](https://cpui.io/zh-cn/) 测试台。Windows 使用 MSVC 工具链。工作区默认只构建模型库和解码库。测试台和命令行工具分别构建。

```powershell
cargo run --locked --profile workbench -p xhim-workbench
```

构建后可直接打开 `target/workbench/xhim-workbench.exe`。测试台在进程内调用 Rust 解码器，运行无需 Python、后台服务或网络。它是开发工具，不随正式输入法发布。

- 输入 `nihc,aidamoxk!`，查看整段预览、切分、候选名次和解码耗时。按空格确认，1–5 选词，- 和 = 翻页。
- 填入整段预期，或右键点击候选，查看命中名次。点“保存错例”，换模型后重新加载，在错例库中点“全部复测”。
- 默认关闭个人偏好和邻键纠错。自定义词、上文、数字直输、跨窗口回填及本地数据位置见[测试台手册](docs/WORKBENCH.md)。

### 常用示例

|按键|预期候选|
|---|---|
|xnheulpb|小鹤双拼|
|aidamoxk|AI大模型|
|nihc,aidamoxk!|你好，AI大模型！|
|aidayuyjmoxk|AI大语言模型|
|nihcuijp|你好世界|
|woysaixpddma|我用AI写代码|
|ysgittijn|用Git提交|
|scrollwidth|scrollWidth|
|mapfhfa|map方法|
|mapdvxl|Map对象|
|woysgpt4xpddma|我用GPT4写代码|
|code|错的、code|
|czde|凑的|
|ai|上文“我”偏向“爱”，上文“生成式”偏向“AI”|

## 准备模型

Git 中不存放训练权重和生成的词典。首次克隆后，从已有环境复制同一轮训练产生的三个文件到 `model/`，或按[训练说明](docs/TRAINING.md)自行生成。公开数据来源见[材料与致谢](docs/SOURCES.md)。

|文件|用途|
|---|---|
|`model/lm.int8.safetensors`|量化后的语言模型，内含有序词表|
|`model/lexicon.json`|小鹤双拼、英文词条及按上下文选择大小写的索引|
|`model/rank.json`|候选排序系数|

### 命令行查询

在仓库根目录执行 `cargo xhim query` 可连续试打，输入 `/q` 退出。命令行与测试台使用同一个 Rust 解码器。加 `--lexicon` 时只加载词典，加 `--no-rank` 时使用词典和语言模型，跳过排序器。

```powershell
cargo xhim query woysaixpddma
cargo xhim query "nihc,aidamoxk!"
cargo xhim query ai 生成式
cargo xhim query nihv --correct
cargo xhim query ysgittijn --lexicon
```

### 获取训练数据

公开语料的下载地址和 SHA-256 校验值保存在 [training/sources.json](training/sources.json)。在新机器上可用 Python 3.11 以上版本和 curl 单独下载，无需先安装 PyTorch。

```powershell
python training/fetch.py
```

文件保存在 `data/raw/`，已下载的文件会重新校验并复用。完整[训练流程](docs/TRAINING.md)包含这个步骤。语料、训练缓存和模型都不纳入 Git。

### 自动化测试与模型对比

仓库的 [Cargo 配置](.cargo/config.toml)提供了 `cargo xhim` 命令，会按需构建并执行 [xhim-tools](crates/xhim-tools/)。以下命令都在仓库根目录运行。

|命令|用途|所需材料|
|---|---|---|
|`cargo test --workspace --locked --profile workbench`|运行模型、解码、计分和 CPUI 操作测试|三个运行文件|
|`cargo xhim eval dev`|单独评测开发集，输出模型成绩和逐条错例|运行文件及 `data/processed/dev_keys.json`|
|`cargo xhim check --dev`|检查数据和自动化测试，计算开发集指标|本地训练数据、运行文件及 Python 训练环境|
|`cargo xhim check --strict`|定版验收，要求开发集和独立测试集的各组首选、前五、前十均不低于固定基线|同上|

完整训练结束后会自动执行 `cargo xhim check`。它评测两个集合并提示下降项。功能测试通过率和文本命中率分开统计，报告记录逐键耗时、各组逐条名次、新增和丢失的命中数，并与固定基线和本机上一个可比版本对照。详见[评测说明](docs/BENCHMARKS.md)。

## 项目结构

|路径|用途|
|---|---|
|[crates/xhim-model](crates/xhim-model/)|读取 SafeTensors，校验并展开 INT8 权重，执行五元语言模型打分|
|[crates/xhim-core](crates/xhim-core/)|依赖 xhim-model，负责中英切分、候选召回、束搜索、排序和会话缓存，供各输入端直接调用|
|[crates/xhim-workbench](crates/xhim-workbench/)|依赖 xhim-core，提供 CPUI 桌面测试台、错例管理和 Windows 回填测试|
|[crates/xhim-tools](crates/xhim-tools/)|调用 xhim-core，提供命令行查询、排序特征采集、批量评测和回归检查|
|[model/](model/)|词典许可及本机生成的三个模型文件|
|[training/](training/)|Python 语料下载、数据处理、模型训练和导出|
|[tests/](tests/)|Python 数据编码与训练集、开发集、独立测试集的隔离检查|
|[docs/](docs/)|[测试台](docs/WORKBENCH.md)、[训练](docs/TRAINING.md)、[评测](docs/BENCHMARKS.md) 和 [演进路线图](docs/ROADMAP.md)|

本地的 `.venv/`、`data/`、`target/`、`release/` 和可执行文件由 Git 忽略。评测不会修改[固定基线](docs/baseline/)。

## 当前边界

支持小鹤双拼和英文，尚未接入自然码、全拼或系统输入法框架。整段按标点分句，只有末段可改选。跨领域生僻人名、英文大小写和多音字仍是主要误差来源。
