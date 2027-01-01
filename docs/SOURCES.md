# 行鹤输入法 XHIM 训练材料与致谢

本机训练使用公开文本、词典及自行编写的短语模板。没有下载预训练权重，也没有收集个人输入记录。将原文转简体、去除标记、按标点切分，统计词频、合成按键后训练。测试台保存的错例不参与训练。

|材料|版本与范围|来源及许可标注|
|---|---|---|
|普通话例句|cmn_sentences，按句子 ID 切分样本，基线快照为 2026-12-19|[Tatoeba 贡献者](https://tatoeba.org/en/downloads) · [CC BY 2.0 FR](https://creativecommons.org/licenses/by/2.0/fr/)|
|MDN 文档|translated-content 的 files/zh-cn 目录下的 index.md。正文清洗后用于训练，另从训练集原文（含代码和标记）统计英文标识符|[MDN 贡献者及修订记录](https://github.com/mdn/translated-content/tree/58184de02739b4908bb027ec8abab48a45b17dbf/files/zh-cn) · [正文 CC BY-SA 2.5](https://github.com/mdn/translated-content/blob/58184de02739b4908bb027ec8abab48a45b17dbf/LICENSE.md)|
|中文维基百科|20231101.zh 的 6 个分片。基础训练取第 2 个分片每篇前 1,600 字，补充训练取全部分片每篇前 6,000 字，按相同条目 ID 划分|[维基百科贡献者](https://zh.wikipedia.org/) · [Wikimedia 数据卡与许可说明](https://huggingface.co/datasets/wikimedia/wikipedia) · [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) / GFDL|
|中文对话|[HundredCV-Chat](https://huggingface.co/datasets/Jax-dan/HundredCV-Chat/tree/cece0fa1b87a8c3fdb08a7c45852863fea7ddfab) 的 `synthesized_.jsonl`，只取合成对话正文，去掉角色前缀|Jax-dan · [数据集标注 Apache-2.0](https://huggingface.co/datasets/Jax-dan/HundredCV-Chat)|
|邮件、消息和改写文本|[SmallTalks](https://huggingface.co/datasets/SmallDoge/SmallTalks/tree/86714624fdc6d17685003031124eec1ab04f382f/smol-rewrite-zh) 的 `smol-rewrite-zh` 训练分片，取用户输入和回复中的中文片段|SmallDoge · [数据集标注 Apache-2.0](https://huggingface.co/datasets/SmallDoge/SmallTalks)|
|中文新闻与社会生活文本|[IndustryCorpus2_news_media](https://huggingface.co/datasets/BAAI/IndustryCorpus2_news_media/tree/e473f485e09e287cfafbe705440b2c3ac794355e/chinese/high) 的 `chinese/high/rank_00082.parquet`，每篇取前 2,400 字用于整句模型训练|BAAI · [数据集标注 Apache-2.0](https://huggingface.co/datasets/BAAI/IndustryCorpus2_news_media)|
|中文编程与技术文章|[IndustryCorpus2_computer_programming_code](https://huggingface.co/datasets/BAAI/IndustryCorpus2_computer_programming_code/tree/2fa2b238d5d3abffa76c49fc2676eda0358df723/chinese/high) 的 `chinese/high/rank_00025.parquet`，每篇取前 2,400 字用于整句模型训练|BAAI · [数据集标注 Apache-2.0](https://huggingface.co/datasets/BAAI/IndustryCorpus2_computer_programming_code)|
|中文口语多轮对话|[LCCC-base](https://huggingface.co/datasets/thu-coai/lccc)（清华 CoAI 清洗中文对话，镜像 [silver/lccc](https://huggingface.co/datasets/silver/lccc/tree/5bd582fa28cd7143f2f9c852e08e23089d677c44) `lccc_base_train.jsonl.gz`），去除汉字间分词空格后用于口语召回统计与整句模型训练|THU CoAI · [MIT](https://huggingface.co/datasets/thu-coai/lccc#licensing-information)，[随包许可](../model/lccc-LICENSE.txt)|
|词频和词条|jieba 0.42.1 的 dict.txt 中的中文词条，筛选长度和频率，转为双拼索引|[fxsjy/jieba](https://github.com/fxsjy/jieba) · MIT，许可文本见 model/jieba-LICENSE.txt|
|万象拼音|[万象词库](https://github.com/amzxyz/rime-wanxiang/tree/1cfd0b0aef6f1be3cdf31b9240370135eb77ebc0/dicts) 的 `jichu`、`duoyin`、`diming`、`mingren`、`yiren` 和 `mixed`，训练中文组词与英文后续搭配，用 `jichu` 核验部署索引中的整词读音，训练口语句尾与同码搭配|amzxyz 与万象拼音贡献者 · [CC BY 4.0](https://github.com/amzxyz/rime-wanxiang/blob/1cfd0b0aef6f1be3cdf31b9240370135eb77ebc0/LICENSE)，[随包署名和修改说明](../model/wanxiang-LICENSE.txt)|
|Rime 官方数据|[八股文](https://github.com/rime/rime-essay/blob/231c194e114d0cdd33cb8efb436d31faac55b8bc/essay.txt) 提供词频，[明月拼音](https://github.com/rime/rime-luna-pinyin/blob/f37b542c8cc41e79682e5e3040154ce6e3f17ff8/luna_pinyin.dict.yaml) 提供词组读音。两者繁转简后匹配|Rime 贡献者 · [八股文 LGPL-3.0](https://github.com/rime/rime-essay/blob/231c194e114d0cdd33cb8efb436d31faac55b8bc/LICENSE)、[明月拼音 LGPL-3.0](https://github.com/rime/rime-luna-pinyin/blob/f37b542c8cc41e79682e5e3040154ce6e3f17ff8/LICENSE)，各上游材料见词典头部|
|雾凇拼音|[Rime Ice](https://github.com/iDvel/rime-ice/tree/1b6b7d8f02889df9a7fb17e6597bcb4b3835c8f9) 的 `cn_dicts/base` 提供短词标音词频，并交叉核对万象长词的词面，`cn_dicts/ext` 补充读音，`en_dicts/cn_en.txt` 提供混输搭配|iDvel 与贡献者 · [GPL-3.0](https://github.com/iDvel/rime-ice/blob/1b6b7d8f02889df9a7fb17e6597bcb4b3835c8f9/LICENSE)，基础词表与 THUOCL、扩展词表与八股文有重叠|
|技术词汇|[THUOCL IT](https://github.com/thunlp/THUOCL/blob/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_IT.txt) 的中文词频与中英搭配|THUNLP · [MIT](https://github.com/thunlp/THUOCL/blob/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/LICENSE)|
|词组读音与多音字|pypinyin 0.56.0，辅以人工常见读音表|[python-pinyin](https://github.com/mozillazg/python-pinyin) · MIT，许可文本见 model/pypinyin-LICENSE.txt|
|繁简转换|OpenCC 1.4.2 的 t2s|[OpenCC](https://github.com/BYVoid/OpenCC) · Apache-2.0|
|双拼键位依据|小鹤双拼，独立实现音节转换|[小鹤官网](https://flypy.cc/) · [Rime 小鹤规则](https://github.com/rime/rime-double-pinyin/blob/master/double_pinyin_flypy.schema.yaml)|

Tatoeba 按周更新，可从句子 ID 访问对应条目和作者，格式为 https://tatoeba.org/en/sentences/show/1 。维基百科可用数据集的 url 和 id 追溯修订历史。MDN 可按相对路径查看 Git 历史。

下载地址和校验值保存在源码仓库的 `training/sources.json`。在仓库根目录运行 `python -m training.corpus.fetch`，可将归档和本次校验记录下载或保存到 `data/raw/`。MDN 初次使用的主分支归档与固定提交归档根目录名不同，已核对用于训练的简体中文文档。源材料保留各自许可，重新分发前应核对所选版本的署名及相同方式共享等条件。

行鹤使用小鹤双拼键位，是独立训练和实现的实验项目。
