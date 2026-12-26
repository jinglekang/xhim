# 从零训练行鹤输入法 XHIM

在仓库根目录运行下列命令。只想运行输入法或测试解码器时，请看 [快速开始](../README.md)。

## 下载和复用语料

[training/sources.json](../training/sources.json) 集中记录下载直链和 SHA-256 校验值。[下载脚本](../training/fetch.py) 直接读取这份清单。只下载语料需要 Python 3.11 或更高版本，以及 PATH 中的 curl。

```shell
python training/fetch.py
```

|原始文件|数据范围|版本|
|---|---|---|
|`cmn_sentences.tsv.bz2`|Tatoeba 普通话例句|基线日期 2026-12-19，下载地址随官方更新|
|`mdn.zip`|MDN 简体中文文档，含用于补充英文词典的代码和标记|固定 Git 提交，清单同时记录基线缓存的归档校验值|
|`hundredcv-chat.jsonl`|生活、校园和工作场景的中文合成对话|[cece0fa](SOURCES.md)|
|`smol-rewrite-zh.parquet`|SmallTalks 中文改写文本，含邮件、消息和办公沟通|[8671462](SOURCES.md)|
|万象拼音 6 份词库|基础词、地名、名人、艺人、多音词和中英搭配|[1cfd0b0](SOURCES.md)|
|Rime 八股文、明月拼音|繁体词频与词组读音|[231c194 和 f37b542](SOURCES.md)|
|雾凇拼音 3 份词库|基础词、扩展读音和中英搭配|[1b6b7d8](SOURCES.md)|
|`THUOCL_IT.txt`|技术词频和中英搭配|[a30ce79](SOURCES.md)|
|`wiki.parquet` 和 `wiki-{0,2,3,4,5}.parquet`|中文维基百科 20231101.zh 共 6 个分片。基础训练取第 2 个分片，补充训练取全部分片|固定数据集修订及每个分片的 SHA-256|

下载器校验已有文件，仅下载缺失项。换机时也可以直接复制 `data/raw/` 后运行相同命令。每次成功校验后，脚本将实际使用的文件地址和校验值写入本机 `data/raw/sources.json`。jieba 词典、pypinyin 读音表和 OpenCC 转换表随[指定版本的依赖](../training/requirements.txt)安装，混输模板由 [prepare.py](../training/prepare.py) 和 [adapt_terms.py](../training/adapt_terms.py) 生成。

[Tatoeba 每周更新](https://tatoeba.org/en/downloads)。如需与基线使用完全相同的例句，请保留或复制原来的 `cmn_sentences.tsv.bz2`。若接受新快照，单独下载用 `python training/fetch.py --new-tatoeba`，完整训练用 `.\training\train.ps1 -NewTatoeba`。该选项仍复用已有缓存，仅放宽普通话例句的版本校验。更换语料会改变评测结果。

## 环境和执行

重训会覆盖 `model/` 中的三个运行文件及本地训练记录。要保留现有版本，可在单独的工作副本中运行。首次下载的 22 个原始文件共约 2.00 GB，另需为补充语料、编码、计数、检查点和 PyTorch 依赖预留磁盘空间。下列环境按 Windows、Python 3.13 和 CUDA 12.8 版 PyTorch 配置。

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r training/requirements.txt
.\.venv\Scripts\python.exe -m pip install torch==2.8.0+cu128 --index-url https://download.pytorch.org/whl/cu128 --extra-index-url https://pypi.org/simple
.\training\train.ps1
```

训练流程需要 Rust 稳定版、Cargo 和 curl，Windows 使用 MSVC 工具链。训练入口先构建 [xhim-tools](../crates/xhim-tools/)，再获取并校验语料、生成训练数据、训练模型和排序器。最终导出后调用 `cargo xhim check` 检查数据隔离、运行 Rust 工作区测试并记录[评测历史](BENCHMARKS.md)。GPU 训练固定了随机种子，结果仍可能受硬件和算子版本影响。

## 数据目录

[训练入口](../training/train.ps1) 按顺序执行各阶段。[路径定义](../training/paths.py) 把本机数据放在 `data/`，首次运行会自动建目录。

|目录|内容|
|---|---|
|`data/raw/`|原始压缩包、Parquet、公开词库和本次下载的 `sources.json`|
|`data/processed/`|切分文本、词频、训练词典 `lexicon.json`、二进制训练样本、按键及排序特征|
|`data/checkpoints/`|五元语言模型 `lm.pt`、组词模型 `words.pt`、同音词输出层 `context.pt`、按键模型 `keys.pt`、音节模型 `phonetic.pt`、整句复核 `review.pt` 和分领域统计 `grams.safetensors`|
|`data/reports/`|当前训练记录、评测结果和开发集错例|
|`data/logs/`|本机保存的安装和训练日志|
|`model/`|桌面端所用的量化权重、词典、排序器和许可文本。只有许可文本纳入 Git|

## 分领域统计和连续输入

基础语料、词典、开发集与同音词上下文准备好后，可以单独运行以下阶段。[训练入口](../training/train.ps1)已包含这些步骤。保留同一轮的基础检查点时，最后执行 [导出和部署](#导出和部署) 中的导出命令。

```shell
python training/language_data.py
cargo xhim corpus
python training/train_grams.py
python training/train_keys.py
python training/train_review.py
python training/train_phonetic.py
```

[基础语料](../training/prepare.py)先按文档确定分区和抽样顺序，再从训练侧删除与开发集、独立测试集整句相同的记录，比较时忽略空格和英文大小写。保留基础词表中的编号，扣除被移除记录的频次，重新生成训练序列和词典。

[补充语料](../training/language_data.py)按条目 ID 沿用百科划分，处理全部 6 个分片，每篇取前 6,000 个字符。对话按整组分区，原文和改写留在同一分区。仅使用训练区，繁转简后保留含汉字、去掉空白后长度为 2 至 90 的片段。剔除与开发集、独立测试集、日常和上下文评测整句相同的片段，比较时忽略空白和大小写。

[语料编码器](../crates/xhim-tools/src/corpus.rs)按领域清洗输入，单独统计各阶段跳过的标题、重复句和无训练目标的窗口。

- 百科跨分片去重，跳过「参考资料」「外部链接」等独立标题。含数字且没有英文字母的行，去重时忽略空白并把每段连续数字视作同一标记。这条规则只用于判重。带英文字母的产品名和版本号按原拼写区分。
- 普通话例句和补充对话合并去重，重复时优先保留普通话例句。技术文档只跳过连续重复行。分领域统计还会按编码后的完整序列去重，排除合成模板和开发集。
- 序列训练共用 `language/encoding.json` 中的英文词 ID 和每个双拼码前 60 个汉字的次序。读音优先匹配长词，再按单字处理。音节和整句复核训练跳过没有可预测汉字的窗口。按键模型仍保留这些窗口中的英文、数字和大小写标签，切窗时保持双拼音节完整。这些序列模型只用开发样本计算验证损失。

|产物|训练方法|用途|
|---|---|---|
|`grams.safetensors`|[分领域统计](../training/train_grams.py)在技术文档、会话和百科中分别统计一至四元组，保留有序的高频后续词及低频搭配线索|搜索过程中估计前后搭配，整句复核时比较不同领域的代价|
|`keys.pt`|[两层双向 GRU](../training/train_keys.py)，每个方向 128 维，窗口 24 键，基础 36,000 步、技术补训 7,500 步|估计双拼边界、英文大小写、数字和同码字类别|
|`review.pt`|[单层双向 GRU](../training/train_review.py)，每个方向 64 维，窗口 12 个单元。随机初始化后直接训练 28,000 步，再提高技术文档占比补训 4,000 步。补训时随机隐藏 45% 的已知英文标识符|在相同切分的候选中比较同音字。分别取目标字前后的状态，避免读取目标字本身|
|`phonetic.pt`|[两层双向 GRU](../training/train_phonetic.py)，每个方向 256 维，窗口 12 个音节|仅从双拼音节估计各位置的同码字代价|

二、三、四元组进入有序计数表的最低次数分别为百科 16 / 90 / 420，会话 1 / 5 / 10，技术文档 1 / 2 / 4。会话四元组还有一条保留条件。左右两个三元组都达到阈值，且两个方向的条件概率几何平均值不低于 1/3 时，即使整段出现不足 10 次也会保留。

百科另保留能说明搭配关系的低频三、四元组。设整段出现 `c` 次，去掉末尾和开头各一个单元后，左右片段分别出现 `a`、`b` 次，重叠部分出现 `m` 次。例如 `ABCD` 对应 `ABC`、`BCD` 和 `BC`。

1. 只考虑出现至少 2 次、尚未进入计数表的片段。计算实际频次相对独立估计的倍数 `g = c × m / (a × b)`，要求 `g ≥ 1.5`。
2. 按 `c × ln(min(g, 5000)) / √min(a, b)` 筛选。三元组得分至少 1.2，且左右二元组都进入计数表。四元组得分至少 3.5，排除句首和句末等特殊标记，左右三元组至少有一个进入计数表或被选为低频搭配。
3. 将筛出的三、四元组分别写入 3 MiB 和 2 MiB 的布隆过滤器。解码时每次探测四个位。过滤器可能误报，只给已有相邻证据、缺少计数的合法路径补分。补入的计数受两侧片段限制，三元最多 4 次，四元最多 6 次。

[混输写法](../training/technical.py)分别统计 MDN 训练文档的正文和含代码的原文。`lexicon.json` 的 `technical` 记录标识符、备选拼写和上下文线索。通用大小写线索至少出现 10 次。针对单词的线索要求该词有备选拼写，且同一上下文至少出现 3 次。若该上下文只出现一种写法，且它已占该词正文用例的 90% 以上，就省去这条线索。解码时结合相邻汉字和按键边界区分英文缩写与双拼，恢复大小写时保持字母顺序。

[解码器](../crates/xhim-core/src/language.rs)把双拼音节和英文位置相同的候选分组，组内比较同音字，组间比较中英文边界。双向音节模型和整句复核分别提供读音和前后文证据。对于会话语料明显支持的读法，结合整句音节代价复核。超出按键模型窗口时，若同一段六键上下文出现至少三次，只有一处中英文切分与其余位置不一致，降低这条路径的排名。

上下文只用当前可见的文字。直接上文以当前分句为界，同一行最近 128 个字符内较早分句的重复词可以影响短词排序。换行截断提示。续打和回删后重新比较未确认的候选，保留已锁定的词，不修改已上屏文字。这些上下文不写入个人词库。

## 导出和部署

基础训练在 CUDA 上使用 BF16 混合精度，模型主参数以 FP32 保存。导出时直接从 FP32 参数逐行计算 INT8 权重和缩放系数。额外转一次 FP16 会引入一次舍入，当前桌面解码器也不读取 FP16 文件。

五元语言模型和同音词输出层训练完成后，依次执行基础术语补训和词库搭配补训，再用 [export.py](../training/export.py) 导出量化权重和词典。[rank.py](../training/rank.py) 用这套部署文件采集候选并训练排序器。中间检查点只写入本机训练目录。

重新导出需要同一轮的 `lm.pt`、`words.pt`、`context.pt`、`keys.pt`、`review.pt`、`phonetic.pt`、`grams.safetensors` 以及 `data/processed/` 下的 `language/encoding.json` 和 `lexicon.json`。导出会重写部署权重和词典，保留已拟合的排序器。更新模型后，如需用新的候选重新拟合排序器，接着运行 `python training/rank.py`。

```powershell
.\.venv\Scripts\python.exe training/export.py
```

|运行文件|生产者|内容|
|---|---|---|
|`model/lm.int8.safetensors`|[export.py](../training/export.py)|五元语言模型、组词、同音词、按键、音节、整句复核和分领域统计|
|`model/lexicon.json`|[lexicon.py](../training/lexicon.py) 生成，[export.py](../training/export.py) 复制|双拼索引 `cn`、英文词表 `en`、术语列表 `pinned`、备选写法 `variants`、上下文提示 `caseHints` 和技术词拼写与搭配 `technical`|
|`model/rank.json`|[rank.py](../training/rank.py)|`weights` 为 [解码器](../crates/xhim-core/src/lib.rs) 的 10 个排序系数，`endings` 为句末单字的权重表|

若已保留同一轮的 `data/reports/rank.json` 与 `data/processed/talk.txt`，可复用拟合好的系数，只重算句末统计并导出 `model/rank.json`。缺少系数时按完整训练流程执行。更新程序时需一同更新排序文件。

```powershell
.\.venv\Scripts\python.exe training/rank.py --export-only
```

[排序器](../crates/xhim-core/src/ranking.rs)把当前分句末尾视为可能的句尾。训练时只统计普通话训练片段中的非首位汉字，要求出现至少 24 次且至少 90% 位于末尾。以加一平滑后的句末对数几率减去全体汉字的对应值，权重限制在 0 到 5。当前语料选出了「啊、吗、吧、哦、呢、啦、呀、喔」。纯中文输入只给一条受支持的完整路径加分，且最多领先原首选 1 个代价单位。已识别的强整词和单独输入的无上文单字保持原排序。续打从原始按键重新计算，搜索过程不累积句末分。

三音节整词与「一字加二字」「二字加一字」竞争时，结合词典路径与组词模型评分。在长串搜索中，首个三字词获得的补偿最多抵消它与当前最佳前缀的差距。整句重排保留已有的词边界，切分相同的前五条路径可用句中二字词的成词证据打破接近的分数。

部署时直接读取上表三个文件，权重和词典均不压缩。三者的实际文件大小之和必须小于 50,000,000 字节。导出权重、写入排序器、检查和打包时都校验体积。安装包大小和[运行内存](BENCHMARKS.md#连续输入与领域重排)另计。

五元语言模型保留四个特殊单元、前 3,200 个高频汉字、前 384 个英文词、两个字母以内的标识符和全部补训术语。`lm.pt` 中的 `adapted` 记录两个补训阶段的词形。导出时按相同的 ID 映射选取各位置的输入行、输出行和偏置，组词矩阵按保留读音同步选取。完整双拼词典和序列模型的同码字分组保持不变。

[加载器](../crates/xhim-model/src/lib.rs) 读取格式为 `xhim-neural-5gram-v8` 的 SafeTensors。元数据 `vocab` 按 ID 顺序存储词表，前四项固定为 `<s>`、`<unk>`、`<en>`、`<num>`。元数据 `logz` 保存自归一化常量，`quantization` 为 `symmetric-int8-per-row`。更新时保持程序与模型版本一致。

设词表长度为 V，向量维度为 D。`context.weight` 是形状为 [4V, D] 的 INT8 矩阵，按上文位置从远到近排列。`output.weight` 的形状为 [V, D]。对应的 `context.scale` 和 `output.scale` 各行有一个 FP32 缩放系数，`output.bias` 为 V 个 FP32 偏置。正向模型启动时将量化值乘以每行的缩放系数，恢复为 FP32 参与运算，实际内存占用高于文件大小。

### 用后文复核整句候选

[音节模型](../crates/xhim-model/src/phonetic.rs)对 3 至 12 个完整的双拼音节做一次双向编码。训练目标是每个音节组内的汉字编号，每组最多 60 个字。输入不含目标汉字，后续音节可以改变前面同音字的排序。每次查询的前缀搜索和整句重排共用同一份结果。不完整的编码和英文混排路径仍由按键模型、分领域统计与整句模型处理。

训练使用种子 918，初始学习率 0.0025，共 70,000 步。每批取百科 320、对话 64、技术文档 56、普通话例句 56 和补充语料 16 个窗口。百科取样步长为 2。检查点和训练记录分别写入 `data/checkpoints/phonetic.pt` 和 `data/reports/phonetic-training.json`。

### 用左右文区分同码字

[整句复核](../crates/xhim-core/src/language.rs)从相同音节切分中选取靠前的完整候选，用左右两侧的文字比较同音字。英文标识符以整体参与复核。若新候选会拆开两条路径共同前缀中已有的高分三字词或四字词，保留原有词边界。续打和回删都根据当前按键重新计算。

已有训练编码和[其余部署检查点](#导出和部署)时可以单独训练音节模型。

```powershell
.\.venv\Scripts\python.exe training/train_phonetic.py
.\.venv\Scripts\python.exe training/export.py
cargo xhim check --dev
```

命令行和[测试台](WORKBENCH.md)共用 Rust 模型库和解码库。完整导出后执行 `cargo xhim check --strict` 对照固定基线，在测试台底栏刷新模型即可复测本机错例。测试台和命令行工具均为独立开发工具。

## 训练同音词排序

[contexts.py](../training/contexts.py) 按整篇文档的摘要划分新语料。同一对话中的所有轮次、同一改写任务的原文和回复进入同一分区。去重后，用新语料的训练部分和已有的普通话例句、MDN 训练文本，提取二字词前连续的 1 至 4 个汉字。对照词来自双拼索引，排除有多种编码的词。每个词至少有 24 种不同上文，每组至少两个词。剔除与开发集、测试集原句相同的训练片段，以及专项评测使用的上文窗口。

[train_context.py](../training/train_context.py) 冻结语言模型的编码器，复用它的 384 维隐藏向量，对同码词做组内交叉熵训练。相同窗口重复出现时，权重为出现次数的平方根，最高为 2。每批 2,048 个窗口，种子 713，训练 8 轮。后续英文术语训练不修改中文上下文向量。导出时 `homophones` 记录按键与词的对应关系，`homophone.weight` 和 `homophone.scale` 使用与语言模型相同的逐行量化。部署只需更新程序和三个运行文件。

已有基础训练语料、双拼索引、按键评测集和 `lm.pt` 时，可以单独训练这一层。更换基础语言模型后需重训同音词层。重新导出需保留[其他检查点和编码表](#导出和部署)。

```powershell
.\.venv\Scripts\python.exe training/fetch.py
.\.venv\Scripts\python.exe training/contexts.py
.\.venv\Scripts\python.exe tests/check_data.py
.\.venv\Scripts\python.exe training/train_context.py
.\.venv\Scripts\python.exe training/export.py
cargo xhim eval context
cargo xhim check --strict
```

## 更新公开词库和短词打分模型

已有[其余部署检查点和编码表](#导出和部署)、上下文评测和训练样本、`counts.json`、`data/processed/lexicon.json` 和本版开发集、测试集按键时，可单独更新组词模型。下列命令保留语言模型与本地个人词库。

```powershell
.\.venv\Scripts\python.exe training/fetch.py
.\.venv\Scripts\python.exe training/dictionaries.py
.\.venv\Scripts\python.exe tests/check_data.py
.\.venv\Scripts\python.exe training/train_words.py
.\.venv\Scripts\python.exe training/export.py
cargo xhim check --strict
```

[dictionaries.py](../training/dictionaries.py) 将八股文、明月拼音转换为简体，按来源和词长筛选。带注音的词优先使用原有标注，无注音的词先查同词标音，再用 pypinyin 补读音。对照单字索引逐音节校验，按词面和完整小鹤编码去重。读音映射到不同按键时分别保留，无注音的词频在已有读音间均分。只差声调的读音共用编码。

`PROFILES` 定义每份词库的最低词频和参考频率。保留万象基础词频尺度，其他来源按参考频率映射到同一尺度并截断极值。万象各表内部取最大值，存在转载关系的雾凇、八股文和 THUOCL 也取最大值。两组都收录的词使用较大值加较小值的四分之一。明月拼音和雾凇扩展词表仅提供标音。

训练及采样前排除开发集、测试集完整答案。清洗结果写入 `data/processed/dictionary.json`，来源摘要、去重统计及校验值在 `data/reports/dictionary.json`。更换词库、训练词表、读音索引或评测划分后重新执行清洗与数据检查。

[train_words.py](../training/train_words.py) 按词和读音训练组词向量，用同音字替换构造反例。三四字词还会跨编码交换单字，抑制生造的人名和词组。反例排除索引已知词、训练词及保留集答案。统计见 `data/reports/words.json`。

`readings` 存储小鹤双拼键对和单字，例如 `ci词`。设读音条数为 R，`word.weight` 的形状为 [4R, 320]，`word.scale` 保存每行的 FP32 缩放系数。按位置取出读音向量，逐维相乘再求和，拟合经过截断的对数词频。运行时直接做 INT8 乘积与整数累加，按行缩放还原分值。原始词库和训练样本留在训练端。

短词打分在候选搜索之后执行。完整中文双拼的首选由单字拼成时，对二至四字候选补充成词证据。两字首选已命中词典时提高打分门槛。三四字首选已包含词组时跳过整词加分。

对首选末尾两个单字，解码器会检查最后四个音节能否拆成两个可信二字词，按较弱一段的证据计分。跨分界的二字词更强、或三四字整词已有足够证据时，保留原分段。整词与分段证据取较高值。连打时，末尾证据仅重排原先最靠前的 5 条路径，避免局部相符的长句挤掉整句更可信的候选。单独输入一个二字词时，同码消歧可以使用完整候选池。对末尾两个音节的同码词，使用已上屏上文和当前候选前缀共同打分，仅比较前缀完全相同的中文完整候选。模型无法恢复搜索阶段已淘汰的路径，个人词库的精确匹配仍优先。

## 单独更新词典

如果已有本版 `prepare.py` 生成的 `data/processed/` 和已下载的 `data/raw/`，可先更新训练词典并检查数据划分。更新部署文件还需要[导出所需的检查点和编码表](#导出和部署)。

```powershell
.\.venv\Scripts\python.exe training/lexicon.py
.\.venv\Scripts\python.exe training/dictionaries.py
.\.venv\Scripts\python.exe tests/check_data.py
.\.venv\Scripts\python.exe training/export.py
```

这一步同时刷新开发集和测试集的按键文件。若改动了单字读音组或同码字顺序，需要从编码阶段重新训练，确保按键、音节和整句模型使用同一组编号。词频和术语变动可直接按[评测说明](BENCHMARKS.md)对照后重新打包。

英文索引按训练集统计词频，保留常用的大小写备选。OneDrive、Teams、CSV 等办公产品和格式沿用技术词的规范写法和最低频次。词典可以单独更新，生成训练例句的随机采样序列不变。额外从 MDN 训练文档原文补入重复出现的 5–24 字母标识符，允许整词命中，限制它们参与短前缀补全。代码块不进入语言模型训练。文档的训练、开发和测试划分与正文清洗共用同一个函数。

[混输召回](../crates/xhim-core/src/lexicon.rs) 从英文词表按不同拼写统计含起止边界的字母三元组。输入至少六键时，允许 4–16 个字母的陌生拼写作为一个单元，与中文路径共同竞争。其余按键须能按双拼音节切分，跳过整串英文、可完全切作中文的片段、夹在中文之间的已知英文词和已知复合词。模型和词典共同给新路径打分。首选中由多个片段拼出的异常大小写可恢复成首字母大写，同时保留小写备选。

用例句、MDN 和百科训练正文统计英文词左侧或右侧的两个汉字。某个备选写法在该上下文至少出现 2 次，且占比达到 75% 时，可覆盖默认写法，例如 `map方法` 和 `Map对象`。对全小写按键的完整候选，先做词级排序，再生成大小写备选。同一候选中重复的英文词可以一起切换写法。手打大写的分段跳过自动恢复。

### 混输排序与原文保护

[解码器](../crates/xhim-core/src/lib.rs) 仅对全小写按键的完整候选使用下列证据。手打大写保留原拼写，Enter 可直接提交整串按键。个人词频仍在公共候选重排后生效。

- **句尾缩写**　候选含至少两个中文词段且英文仅有一个双字母大写缩写时，检查它是否位于句尾。词典加载时为频次至少 1,600 的缩写预计算加分。将同码汉字的词典代价还原为频次并求和，按 `max(0, 6.5 − ln(1 + 同码汉字总频次 / 英文频次))` 抵扣代价。这样能提升「这是我的ID」，同时抑制与「是」「时」同码的 UI。
- **相邻术语**　两个已知技术词中间隔一至三个汉字时，整条路径最多抵扣一次 8 分。后一术语只有两个字母时，限定中间只隔一个字，保留「用React写UI」和「使用Git提交时」的不同切分。
- **数字和标识符**　含数字的输入跳过只用字母样本训练的线性排序器。若各段字母都能匹配英文词，保留原排序。否则，当最佳完整解读包含一个多音节中文词时，整串原文的代价至少比该解读高 1 分。混输句末的独立单字可复用语气词权重，仅比较英文、数字、前文和音节位置一致的路径，最多领先原首选 1 分。

## 模型与解码

1. [prepare.py](../training/prepare.py) 按 Tatoeba 句子 ID、MDN 文档路径或维基条目 ID 划分数据，繁转简、切片、去重并生成短语样本。抽样完成后，在训练侧去掉与开发集、独立测试集仅有空白或大小写差异的整句，保持评测顺序和训练词表 ID 稳定。词频、拼写和训练样本都扣除这些重复句。额外模板只进入训练集。字符数和编码量见 `data/reports/corpus.json`。
2. [flypy.py](../training/flypy.py) 校验拼音音节并映射小鹤键位。[lexicon.py](../training/lexicon.py) 汇总中文词条读音并生成英文索引。中文完整音节、英文、数字等都可以从不同位置开始，无需把整串按固定奇偶切分。未完成的末码、部分简拼和英文前缀可产生额外候选。邻键纠错只覆盖 4–14 键的单个中文词条一次替换。
3. [train.py](../training/train.py) 随机初始化含 15,736,832 个参数的前馈神经五元语言模型。前四个文本单元分别查表，求和后经过 ReLU，预测下一单元。词表 8,192，维度 384。以交叉熵加自归一化损失训练 10,000 步，每步 6,144 个目标。模板、例句和 MDN 训练时加权采样。没有使用预训练大模型。
4. [adapt_terms.py](../training/adapt_terms.py) 使用 11,520 条合成及回放样本继续训练 240 步，只更新 AI、GPT、ChatGPT、OpenAI、DeepSeek、Qwen 六个英文词在四个位置的 24 行上下文权重。中文词的参数保持不变。示例中的“AI大模型”属于针对性测试，不计入独立评测集。
5. `training/adapt_terms.py --dictionary` 在第 4 步的检查点上执行一次。中英搭配要求包含至少两个字母的英文词，后接汉字，且英文词同时存在于语言模型词表和解码索引中。按大小写折叠去重。至少有三种不同搭配的英文词才更新四个位置的上下文向量。每步混合 192 个词库目标和 576 个训练语料回放目标，共 120 步。按搭配数 n 以 n/(n+8) 的比例应用更新。输出层及中文向量保持冻结。已完成该阶段的模型需从补训前的检查点重新开始，避免重复累积更新。
6. [xhim-core](../crates/xhim-core/src/lib.rs) 默认在中间位置保留 8 条路径。加载排序器后，输入达到 8 键时，额外保留与当前位置最优路径代价相差不超过 6 的路径，总数最多 32 条。搜索阶段用位图记录每段末键及中文段位置，完成搜索后才构造分段字符串。如果四个小写字母可拆成两个完整的中文音节，首音节最多保留 16 条路径，整词打分前的候选池从 32 条扩大到最多 64 条。额外名额只用于按完整音节组字，英文、简拼和纠错路径沿用常规上限。后续按键完整匹配两个字及以上中文词条时，允许一条被淘汰的英文术语路径继续竞争。例如 `ai` 和“大模型”共同打分，避免只根据左侧文字过早放弃 `AI`。自归一化让解码时只需计算命中词条对应的输出向量。候选共享本次查询内已算出的状态。输入时仅对变化的分句及上文受影响的分句重新搜索。
7. [rank.py](../training/rank.py) 写入 `data/processed/pairs.json`，调用 [`cargo xhim features`](../crates/xhim-tools/src/features.rs) 读取词典和量化语言模型。此时无需 `rank.json`，已有的排序权重也不会参与采样。从前 32 条路径中取完整候选，在恢复大小写前按忽略英文大小写的文本去重。每组首项为正确答案，随后最多 15 个负例。找不到正确答案或没有竞争项时跳过该组。特征写入 `data/processed/features.json`，由 Python 读取并训练排序器。排序器用 10 项特征校准词典代价、神经分数、分段数、英文词长及术语等。显式指定大小写的串保留原始路径排序。含数字的中文短句只复核代价接近的中文候选，保留英文标识符和产品名。对纯小写的混输按键，在整句重排后检查首选。为其中首个缺少拼写备选的非固定英文词补充小写原文，词典外拼接的名字还提供首字母大写形式。仅处理至少四个字母的词，同词一起改写，保留原有中文切分。

随仓库保存的[语料统计](baseline/corpus.json)、[训练记录](baseline/train.json)和[评测结果](BENCHMARKS.md)对应当前基线。重训或评测不会自动更新这组记录。排序器训练详情和系数保存在本机 `data/reports/rank.json`。更新分发模型时请一并核对下载清单、基线和[材料来源](SOURCES.md)。
