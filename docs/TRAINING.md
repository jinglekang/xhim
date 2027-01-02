# 从零训练行鹤输入法 XHIM

在仓库根目录运行下列命令。只想运行输入法或测试解码器时，请看 [快速开始](../README.md)。

## 发布已验收的模型

模型指纹、清单、GitHub 预发布附件和干净源码验证见 [GitHub 发布指南](RELEASE.md#发布或复用模型)。

## 下载和复用语料

[training/sources.json](../training/sources.json) 集中记录下载直链和 SHA-256 校验值。[下载脚本](../training/corpus/fetch.py) 直接读取这份清单。只下载语料需要 Python 3.11 或更高版本，以及 PATH 中的 curl。

```shell
python -m training.corpus.fetch
```

|原始文件|数据范围|版本|
|---|---|---|
|`cmn_sentences.tsv.bz2`|Tatoeba 普通话例句|基线日期 2026-12-19，下载地址随官方更新|
|`mdn.zip`|MDN 简体中文文档，含用于补充英文词典的代码和标记|固定 Git 提交，清单同时记录基线缓存的归档校验值|
|`hundredcv-chat.jsonl`|生活、校园和工作场景的中文合成对话|[cece0fa](SOURCES.md)|
|`smol-rewrite-zh.parquet`|SmallTalks 中文改写文本，含邮件、消息和办公沟通|[8671462](SOURCES.md)|
|`lccc-base.jsonl.gz`|LCCC-base 中文多轮对话，用于统计口语频次和训练整句模型|[5bd582f](SOURCES.md)|
|`industry-news.parquet`|BAAI IndustryCorpus2 中文新闻与社会生活文本，每篇取前 2,400 字用于整句训练|[e473f48](SOURCES.md)|
|`industry-code.parquet`|BAAI IndustryCorpus2 中文编程与技术文章，每篇取前 2,400 字用于整句训练|[2fa2b23](SOURCES.md)|
|万象拼音 6 份词库|基础词、地名、名人、艺人、多音词和中英搭配|[1cfd0b0](SOURCES.md)|
|Rime 八股文、明月拼音|繁体词频与词组读音|[231c194 和 f37b542](SOURCES.md)|
|雾凇拼音 3 份词库|基础词、扩展读音和中英搭配|[1b6b7d8](SOURCES.md)|
|`THUOCL_IT.txt`|技术词频和中英搭配|[a30ce79](SOURCES.md)|
|`wiki.parquet` 和 `wiki-{0,2,3,4,5}.parquet`|中文维基百科 20231101.zh 共 6 个分片。基础训练取第 2 个分片，补充训练取全部分片|固定数据集修订及每个分片的 SHA-256|

下载器校验已有文件，仅下载缺失项。换机时也可以直接复制 `data/raw/` 后运行相同命令。每次成功校验后，脚本将实际使用的文件地址和校验值写入本机 `data/raw/sources.json`。jieba 词典、pypinyin 读音表和 OpenCC 转换表随[指定版本的依赖](../training/requirements.txt)安装，混输模板由 [prepare.py](../training/corpus/prepare.py) 和 [adapt_terms.py](../training/recall/adapt_terms.py) 生成。

[Tatoeba 每周更新](https://tatoeba.org/en/downloads)。如需与基线使用完全相同的例句，请保留或复制原来的 `cmn_sentences.tsv.bz2`。若接受新快照，单独下载用 `python -m training.corpus.fetch --new-tatoeba`，完整训练用 `.\training\train.ps1 -NewTatoeba`。该选项仍复用已有缓存，仅放宽普通话例句的版本校验。更换语料会改变评测结果。

## 环境和执行

重训会覆盖 `model/` 中的三个运行文件及本地训练记录。中间导出只含召回模型，需等最后一步合入整句权重后再启动输入引擎。要保留现有版本，可在单独的工作副本中运行。首次下载的 24 个原始文件共约 2.60 GB，另需为补充语料、编码、计数、检查点和 PyTorch 依赖预留磁盘空间。下列环境按 Windows、Python 3.13 和 CUDA 12.8 版 PyTorch 配置。

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r training/requirements.txt
.\.venv\Scripts\python.exe -m pip install torch==2.8.0+cu128 --index-url https://download.pytorch.org/whl/cu128 --extra-index-url https://pypi.org/simple
.\training\train.ps1
```

训练流程需要 Rust 稳定版、Cargo 和 curl，Windows 使用 MSVC 工具链。训练入口先构建 [xhim-tools](../crates/xhim-tools/)，再获取并校验语料、生成训练数据、训练模型和排序器。最终导出后调用 `cargo xhim check` 检查数据隔离、运行 Rust 工作区测试并生成[本次评测报告](BENCHMARKS.md)。GPU 训练固定了随机种子，结果仍可能受硬件和算子版本影响。

从仓库根目录用 `python -m training.<目录>.<模块>` 单独运行某个阶段。模块按职责分组，完整执行顺序见 [train.ps1](../training/train.ps1)。

| 目录 | 职责 |
|---|---|
| [corpus](../training/corpus/) | 下载和校验语料，划分数据集，生成双拼词典和训练样本 |
| [recall](../training/recall/) | 训练召回模型，拟合搜索权重和搭配统计 |
| [sentence](../training/sentence/) | 生成同码候选，训练和量化整句 Transformer，拟合融合系数 |
| [deployment](../training/deployment/) | 构建部署词典，导出并合并两阶段权重 |

## 数据目录

[路径定义](../training/paths.py) 把本机数据放在 `data/`，首次运行会自动建目录。

|目录|内容|
|---|---|
|`data/raw/`|原始压缩包、Parquet、公开词库和本次下载的 `sources.json`|
|`data/processed/`|切分文本、词频、基础词典 `lexicon.json`、扩充词典 `retrieval_lexicon.json`、二进制训练样本、按键及排序特征|
|`data/checkpoints/`|五元语言模型 `lm.pt`、组词模型 `words.pt`、同音词输出层 `context.pt`、按键模型 `keys.pt`、音节模型 `phonetic.pt`、分领域统计 `grams.safetensors`、整句预训练与竞争训练检查点、量化 Transformer 及四项系数|
|`data/reports/`|当前训练记录、评测结果和开发集错例|
|`data/logs/`|本机保存的安装和训练日志|
|`model/`|桌面端所用的量化权重、词典、排序器和许可文本。许可文本与已发布的模型清单纳入 Git|

## 分领域统计和连续输入

[基础语料](../training/corpus/prepare.py)先按文档确定分区和抽样顺序，再从训练侧删除与开发集、独立测试集整句相同的记录，比较时忽略空格和英文大小写。保留基础词表中的编号，扣除被移除记录的频次，重新生成训练序列和词典。

[补充语料](../training/corpus/language_data.py)按条目 ID 沿用百科划分，处理全部 6 个分片，每篇取前 6,000 个字符。对话按整组分区，原文和改写留在同一分区。仅使用训练区，繁转简后保留含汉字、去掉空白后长度为 2 至 90 的片段。剔除与开发集、独立测试集、日常和上下文评测整句相同的片段，比较时忽略空白和大小写。

[语料编码器](../crates/xhim-tools/src/corpus.rs)按领域清洗输入，单独统计各阶段跳过的标题、重复句和无训练目标的窗口。

- 百科跨分片去重，跳过「参考资料」「外部链接」等独立标题。含数字且没有英文字母的行，去重时忽略空白并把每段连续数字视作同一标记。这条规则只用于判重。带英文字母的产品名和版本号按原拼写区分。
- 普通话例句和补充对话合并去重，重复时优先保留普通话例句。技术文档只跳过连续重复行。分领域统计还会按编码后的完整序列去重，排除合成模板和开发集。
- 召回阶段使用 `language/encoding.json` 的英文词 ID 和各键对前 60 个字的顺序。读音优先匹配长词，再按单字处理。按键模型使用英文、数字及大小写标签，切窗时保留完整音节。音节模型使用相同的同码字索引，导出只需该索引和搜索模型。

|产物|训练方法|用途|
|---|---|---|
|`grams.safetensors`|[分领域统计](../training/recall/grams.py)在技术文档、会话和百科中分别统计一至四元组，保留有序的高频后续词及低频搭配线索|搜索过程中估计前后搭配，避免候选过早被剪枝|
|`keys.pt`|[两层双向 GRU](../training/recall/keys.py)，每个方向 128 维，窗口 24 键，基础 36,000 步、技术补训 7,500 步|估计双拼边界、英文大小写、数字和同码字类别|
|`phonetic.pt`|[两层双向 GRU](../training/recall/phonetic.py)，每个方向 256 维，窗口 12 个音节|仅从双拼音节估计各位置的同码字代价|

二、三、四元组进入有序计数表的最低次数分别为百科 16 / 90 / 420，会话 1 / 5 / 10，技术文档 1 / 2 / 4。会话四元组还有一条保留条件。左右两个三元组都达到阈值，且两个方向的条件概率几何平均值不低于 1/3 时，即使整段出现不足 10 次也会保留。

百科另保留能说明搭配关系的低频三、四元组。设整段出现 `c` 次，去掉末尾和开头各一个单元后，左右片段分别出现 `a`、`b` 次，重叠部分出现 `m` 次。例如 `ABCD` 对应 `ABC`、`BCD` 和 `BC`。

1. 只考虑出现至少 2 次、尚未进入计数表的片段。计算实际频次相对独立估计的倍数 `g = c × m / (a × b)`，要求 `g ≥ 1.5`。
2. 按 `c × ln(min(g, 5000)) / √min(a, b)` 筛选。三元组得分至少 1.2，且左右二元组都进入计数表。四元组得分至少 3.5，排除句首和句末等特殊标记，左右三元组至少有一个进入计数表或被选为低频搭配。
3. 将筛出的三、四元组分别写入 3 MiB 和 2 MiB 的布隆过滤器。解码时每次探测四个位。过滤器可能误报，只给已有相邻证据、缺少计数的合法路径补分。补入的计数受两侧片段限制，三元最多 4 次，四元最多 6 次。

[小鹤双拼编码](../training/corpus/flypy.py)将独立成音节的 `n`、`ng` 分别按 `en`、`eng` 的输入习惯处理，双键为 `en`、`eg`。例如「嗯」两种输入都可选。「能」仍用 `ng`。只有读音全部为这类鼻音的字才保留全部别码，字频取训练语料和结巴单字频次的较大值。普通多音字沿用原有读音筛选。

## 更新公开词库和短词打分模型

[dictionaries.py](../training/corpus/dictionaries.py) 将八股文、明月拼音转换为简体，按来源和词长筛选。带注音的词优先使用原有标注，无注音的词先查同词标音，再用 pypinyin 补读音。对照单字索引逐音节校验，按词面和完整小鹤编码去重。读音映射到不同按键时分别保留，无注音的词频在已有读音间均分。只差声调的读音共用编码。

`PROFILES` 定义每份词库的最低词频和参考频率。保留万象基础词频尺度，其他来源按参考频率映射到同一尺度并截断极值。万象各表内部取最大值，存在转载关系的雾凇、八股文和 THUOCL 也取最大值。两组都收录的词使用较大值加较小值的四分之一。明月拼音和雾凇扩展词表仅提供标音。

训练及采样前排除开发集、测试集完整答案。清洗结果写入 `data/processed/dictionary.json`，来源摘要、去重统计及校验值在 `data/reports/dictionary.json`。更换词库、训练词表、读音索引或评测划分后重新执行清洗与数据检查。

[words.py](../training/recall/words.py) 按词和读音训练组词向量，用同音字替换构造反例。三四字词还会跨编码交换单字，抑制生造的人名和词组。反例排除索引已知词、训练词及保留集答案。统计见 `data/reports/words.json`。

`readings` 存储小鹤双拼键对和单字，例如 `ci词`。设读音条数为 R，`word.weight` 的形状为 [4R, 320]，`word.scale` 保存每行的 FP32 缩放系数。按位置取出读音向量，逐维相乘再求和，拟合经过截断的对数词频。运行时直接做 INT8 乘积与整数累加，按行缩放还原分值。原始词库和训练样本留在训练端。

训练时按「双拼码、单字」记录包含该读音的最高融合词频，写入 `words.pt` 的 `support`，与读音表逐项对齐。导出时保留五元模型已收录字的读音，另外保留最高融合词频达到 5,000 的读音。同一个字的其他读音不能借用这一频次。

### 部署时补充整词

[整词筛选](../training/deployment/index.py)分短词和长表达两步。二、三字词从训练词表取得词面、完整按键和融合频次。新增的词面与读音必须在万象基础词表中配对出现，低于该来源训练门槛的读音回查原表。多音字只匹配相应读音。基础索引和评测样本保持不变，筛选过程不读取高频词评测名单。

二、三字词的融合频次至少为 1,500。训练语料中的相邻汉字计数按百科、对话、技术文档分别乘以 1、60、30 后相加，记为 E，补偿各语料规模的差异。

- 二字词满足以下任一条件即可入选。融合频次至少 4,000，或 E 至少 3,000，或同时得到万象与另一来源组的支持且融合频次至少 2,000、语料原始出现次数至少 300。雾凇、八股文和 THUOCL 合计一组。
- 三字词的融合频次至少为 14,000。若前两字的整词首选接第三字的单字首选就能得到目标，保留原切分。句尾模型识别出的语气词也保留独立音节。
- 每个完整按键最多向搜索提供八个整词。已有条目优先占位，剩余位置按新增词代价从低到高填充。单字、英文和已满的同码组保持不变。

令 F 为融合频次，S 为 `sqrt(F × (E + 1))`。新增词的等效频次为 `0.008 × S`，限制在 F 的 0.5% 至 2.5% 之间。已有整词只在该按键没有同码英文、原首选代价至少为 10 时才可按 `0.08 × S` 补强。等效频次沿用基础词典的自然对数代价 `ln(65,000,000 / 频次)`。[spoken.py](../training/corpus/spoken.py) 对清洗后的 LCCC-base 对话去重并排除评测目标，统计单字与已核验的二、三字词频。首次导出词典前须运行 `python -m training.corpus.spoken` 生成 `language/spoken_counts.json`，完整训练脚本会自动执行此步。导出时按 5% 的比例混入口语频次，校准单字主读音的先验并补入高频口语词（如「啥时候」「啥意思」「咋回事」），多音词按已有读音频次比例分摊，不压低常用汉字相对英文或长词的基准。整词和逐字路径继续参与同一套搜索、上下文与混输排序。运行时只加载导出的词典。

#### 长表达与叠词

组词模型按位置学习二至四字的读音与字形搭配。五字以上的俗语、诗词和固定表达通过整词索引进入候选，仍可和前后词一起解码。词典编译和短词训练分别处理长度限制。

- 万象基础词表中许多长词的频次相同。五至三十二字的词面还需见于雾凇基础词表，且两边都标有正频次。用万象的完整标音生成双拼码，保留同一词面的不同有效读音，沿用万象频次计算代价。最长三十二字对应单个分句的六十四键。
- 单字重复构成的二字词须同时收录于万象和雾凇，两份标注各自的两个音节须一致，频次达到各来源的二字词门槛。使用各自标注且单字索引已知的读音，只补没有任何整词的按键，按万象词频排序。两个来源的权重不相加。
- 对于两个双音节词重复构成的四字表达，万象需收录完整词条，两半的读音必须相同，且相应双音节词和读音须已进入组词训练词表。
- 排除开发集和独立集的完整目标。按词面和读音去重，同码已有条目优先，每组最多补到八个整词。运行时按词典的实际最长键数搜索整词和可选前缀。

## 模型与解码

### 训练召回模型

[lexicon.py](../training/corpus/lexicon.py) 生成基础词典。五元模型和同音候选模型分别读取 [prepare.py](../training/corpus/prepare.py) 和 [contexts.py](../training/corpus/contexts.py) 生成的样本。两轮 `adapt_terms.py` 先补训基础术语，再补训词库搭配。

[export.py](../training/deployment/export.py) 不带参数时导出第一阶段权重和词典。[rank.py](../training/recall/rank.py) 用这套文件采集路径特征，拟合检索权重，生成搜索用的句尾与搭配索引。第一阶段保留双拼词格、分领域统计、按键模型和音节模型的剪枝提示。单字、整词、英文和数字沿合法按键路径展开，同一写法只保留代价最低的路径。

导出阶段生成的扩充词典保存在 `data/processed/retrieval_lexicon.json`，检索权重拟合和竞争样本生成都使用其中的中文词条。Rust 编译器把整词、简拼、续打、读音冲突和英文补全索引写入 `model/lexicon.bin`。词面和代价按编号引用，相同代价共用一份 `f64` 数值。同分词条沿用输入顺序。引擎启动时校验格式版本、偏移和引用范围。

只重建索引时可直接使用同一份扩充词典，无需重新训练。在仓库根目录执行 `cargo xhim compile-lexicon data/processed/retrieval_lexicon.json model/lexicon.bin`。 英文拼写代价使用平台数学库计算对数，跨系统重建可能出现浮点末位差异，导致文件摘要改变。发布和跨平台验收统一使用[清单](../model/manifest.json)指定的二进制文件。

### 生成竞争样本

[competition.py](../training/sentence/competition.py) 从训练分区抽取按键、已上屏前文和目标。`mine-recall` 走实际搜索和英文拼写扩展，每组最多保存 32 项。生成器排除受保护的目标、前文及拼接文本，按按键、前文、目标去重。训练及拟合只用前 24 项，禁止往候选池补入参考答案。

用目标文本 UTF-8 字节的 SHA-256 首字节划分数据。相同目标的不同前文、不同按键始终归到相同分区。52 至 255 用于竞争训练，26 至 51 拟合四个系数，0 至 25 只做内部诊断。独立测试集仅用于最终验收。

### 训练单字 Transformer

[sequence_data.py](../training/sentence/sequence_data.py) 把区分大小写的 8,192 词元词表和语料写入 `data/processed/character/`，与召回训练使用的分词数据分开。中文按单字建模，英文保留常见写法及逐字母、数字回退。训练隔离严格排除独立测试集 `test.json`、开发集 `dev.txt`、三步连续 `paired.json`、日常专项 `daily.json`、同音上下文 `context_keys.json` 与独立口语实测集 `colloquial.json`；`continuation.json` 含「好吗」「在吗」等高频自然二字表达，保留自然语料分布不从训练集剔除，仅作为日常功能回归专项而非严格隔离的泛化评测。

[packed.py](../training/sentence/packed.py) 训练 6 层、宽度 512、3 倍前馈扩展的因果 Transformer。每批 96 个 64 位置的块，块内不同样本的注意力与位置相互隔离，单条窗口最多 32 个位置。真实句末和中途停顿使用不同的监督标签。八个语料源按 `balanced` 策略（`talk=6, dialogue=15, lccc=14, news=10, wiki=29, mdn=12, code=8, extra=2`）配比，兼顾真实日常口语、现代新闻生活、百科通识与技术中英混输。按非填充位置计满 3 亿次有效预测。

[contrast.py](../training/sentence/contrast.py) 使用实际同码竞争列表，每组最多 8 项，允许跨切分和中英混排。训练保留检索代价，联合学习正文、结束或停顿和长度的相对尺度。等效批量 32，分两次计算梯度，共 2,500 步。量化后，`fusion-features` 使用同一份权重计算词元数和四项特征。

### 整句评分和个人偏好

正式解码对最多 32 个不同写法使用同一个 Transformer（运行在 AVX2/AVX-VNNI INT8 向量化核上）。四项代价分别为检索、正文、结束或停顿、正文词元数。[fusion.py](../training/sentence/fusion.py) 在校准分区拟合全局系数。按线性组合后的代价从低到高排序，前文来自当前输入会话。相同前文下共用的词元前缀可复用计算，切换前文、模型或加载模式时重新计算。交互菜单沿用 32 项整句候选上限，再加入分步选字入口。大小写变体的相对顺序由解码阶段决定，菜单不重复降权。

无前文的 1 至 2 键单字跳过 Transformer 整句评分。无前文的 4 键输入若不匹配已知英文词，且前四项中有精确匹配的词典整词，也跳过这一步，避免句末权重干扰高频短词。小写输入下，拆分已知整词拼出的多段大写形态或词典频次比达到 ≥ 10:1 的极少见英文大小写变体不参与整句重排，在重排后按检索差值顺排保留，避免少见大小写词元的自归一化漂移打翻规范写法，同时保留均衡大小写变体的上下文重排能力；未完整拼写的简拼（`short`）不参与整句重排，劣于当前锚点的简拼按重排总尺度顺排，避免挤占二键续打同音字；同句内跨逗号等非句末标点出现过的 2 至 4 字中文词会获得有界复现偏置，句末标点后自动重置。

邻键纠错单独保留修正路径。用全局检索系数缩放它与原码最优路径之间的检索代价差，再以重排后的原码首选为基准参与排序。

合并纠错候选后，[两字短句评分](../crates/xhim-core/src/ranking/short.rs)依据模型学到的句尾语气词、读音和语料统计，按前文判断是否调整首选。

- 无前文连打四键时，保留高频整词首选和已有的英文拼写排序。只有按键精确匹配、末字独立成音节、读音和口语语料均支持的短句才可前移。例如 `lwma` 可以选出「累吗」，邻键纠错的「喇嘛」仍可选。
- 前文恰好是一个汉字、继续打两键时，直接使用已上屏的字。候选接近时优先考虑能接成常用词的字，例如「黑」后打 `ma` 得「马」。已有整词或口语证据充分时保留原有优势。语气词要有实际搭配记录、停顿证据和更低的口语代价才可前移。
- 前文末尾有至少两个连续汉字时，若四键首选以独立的语气词结尾，且第二项是分差较小的邻键纠错整词，则比较两者首字与前文末字的搭配频次，并按各自的词频归一化。记录不足或搭配优势不足以抵消分差时，保留原排序。再用末尾最多三个汉字分别按未完句和完整句评分。两次都须有至少两类语料支持纠错，且纠错词的最低代价更低。例如「检测到」后打 `mhma` 首选「木马」，「你现在」后首选「忙吗」。关闭纠错时不会引入邻键候选。

每次短句评分最多将一个候选提到首位，其余候选的相对顺序保持不变。评分结果不参与前缀搜索，继续打字或回删时按当前按键重新判断。之后应用个人调频和自定义词偏好，再生成分步选词菜单。系统和测试台均使用这套 Rust 实现。

## 导出和部署

基础训练在 CUDA 上使用 BF16 混合精度，模型主参数以 FP32 保存。导出时直接从 FP32 参数逐行计算 INT8 权重和缩放系数。额外转一次 FP16 会引入一次舍入，当前桌面解码器也不读取 FP16 文件。

完整流程见 [train.ps1](../training/train.ps1)。若已有同一次训练导出的第一阶段文件、`character-mmi.pt` 和 `competition.jsonl`，可从量化步骤重新生成最终部署文件。

```powershell
$python = ".\.venv\Scripts\python.exe"
$lm = "data/checkpoints/character"
$features = "data/processed/fusion.jsonl"
$fusion = "data/checkpoints/fusion.json"
& $python -m training.sentence.rescore "$lm-mmi.pt" "$lm.safetensors"
cargo xhim fusion-features "$lm.safetensors" data/processed/competition.jsonl $features --width 24
& $python -m training.sentence.fusion $features $fusion
& $python -m training.deployment.export --sentence "$lm.safetensors" $fusion
cargo xhim model-manifest
cargo xhim query woysaixpddma
cargo xhim eval dev
cargo xhim eval paired
cargo xhim check --strict
```

部署文件齐备后，`cargo xhim model-manifest` 校验模型并原子更新 `model/manifest.json`。完整训练脚本会自动执行这一步。`cargo xhim fetch-model` 优先校验本地文件，缺少文件时按清单下载已发布的模型。

|运行文件|内容|
|---|---|
|`model/lm.int8.safetensors`|召回张量、Transformer 权重、词元表与四个全局系数|
|`model/lexicon.bin`|双拼读音、整词与英文拼写索引|
|`model/rank.json`|召回阶段的线性权重、句尾与上下文索引|

`python -m training.deployment.export --sentence` 在临时文件中合并权重，完成后替换原文件。`Engine::load` 要求整句权重和系数同时有效。仅召回模式供训练工具使用。更换词典、检索参数或读音索引后须重新采集候选并检查排序，避免用另一套候选拟合的系数直接部署。

运行[自动化评测](BENCHMARKS.md)，按[发布条件](ROADMAP.md#发布条件)验收。独立集只用于验收。
