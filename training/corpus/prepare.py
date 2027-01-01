"""Split documents, freeze token IDs and exclude held-out sentences from training."""
import bz2
import collections
import hashlib
import json
import random
import re
import zipfile

import numpy as np
import pyarrow.parquet as pq
from opencc import OpenCC

from training.paths import PROCESSED as DATA, RAW, REPORTS, ensure_directories

CC = OpenCC("t2s")
TOKEN = re.compile(r"[一-鿿]|[a-zA-Z][a-zA-Z0-9]*|[0-9]+")
HAN = re.compile("[一-鿿]")
SPLIT = re.compile(r"[^一-鿿A-Za-z0-9 \t]+")
TECH = """AI API GPU CPU USB HTTP HTTPS URL JSON HTML CSS SQL GUI UI UX DNS IP PDF IDE SDK CLI GPU
WiFi Android Linux iOS Windows macOS Apple Chrome Edge Safari Firefox Python Go Rust Java JavaScript
TypeScript Node Docker Git GitHub GitLab OpenAI ChatGPT VSCode React Vue Redis MySQL Markdown
Excel Word PowerPoint PPT GPT CUDA PyTorch TensorFlow npm pip npmjs Web WebGL CSS3 HTML5
CMake Ctrl Shift Enter CD CDN VPN SSH TCP UDP XML PNG JPG SVG UTF8 ASCII Rime Fcitx QQ WeChat
bug code test debug log commit push pull review build update hello world OK app server client
config model prompt token chatbot email link zip file data cache demo wiki main master dev fix
iPhone iPad MacBook DeepSeek Qwen WebSocket WebAssembly localhost UI APIv2""".split()
TECH = list(dict.fromkeys(TECH))

def document_split(domain, key):
    bucket = int(hashlib.sha1((domain+key).encode()).hexdigest()[:8],16) % 100
    return "test" if bucket < 3 else "dev" if bucket < 5 else domain


def sentence_key(text):
    return "".join(text.split()).casefold()


def mdn_documents():
    with zipfile.ZipFile(RAW / "mdn.zip") as z:
        for path in z.namelist():
            if "/files/zh-cn/" not in path or not path.endswith("/index.md"):
                continue
            yield path.split("/files/")[1], z.read(path).decode("utf8")


def docs():
    with bz2.open(RAW / "cmn_sentences.tsv.bz2", "rt", encoding="utf8") as f:
        for line in f:
            sid, _, text = line.rstrip("\n").split("\t", 2)
            yield "talk", sid, text
    for key, text in mdn_documents():
        text = re.sub(r"(?ms)\A---.*?^---|^\s*~~~.*?^~~~", "\n", text)
        text = re.sub(r"(?s)\x60{3}.*?\x60{3}|\{\{.*?\}\}|\]\(.*?\)|<[^>\n]*>", " ", text)
        yield "mdn", key, text.replace("\x60","").replace("**","")
    for batch in pq.ParquetFile(RAW / "wiki.parquet").iter_batches(1500, columns=["id","text"]):
        for doc in batch.to_pylist():
            yield "wiki", doc["id"], doc["text"][:1600]

def synthetic():
    # Only in training. A small amount of everyday and developer terminology.
    verbs = "开发 使用 测试 安装 升级 配置 更新 打开 关闭 运行 支持 调试 检查 下载 学习 试试 了解 研究 这段 那个 这个 通过 利用 关于 这是 他的 最新的 把 用 在 给 写个 写一个 发送 提交 修复 一个 查看 导入 新的".split()
    ends = "教程 文档 功能 代码 数据 版本 模型 开发 环境 接口 示例 服务器 有问题 的配置 可以吗 怎么用 工具 客户端 测试 项目 文件 语言 应用 系统 吗 的问题 输入法 进行测试 的使用方法 就可以了 很方便".split()
    rng = random.Random(995)
    for _ in range(95000):
        yield rng.choice(verbs) + rng.choice(TECH) + rng.choice(ends)
    # Mix natural carrier sentences with technical collocations, preserving word case.
    heads = ["","我","你","我们","他们","大家","请","可以","现在","帮我","怎么","如何","需要","正在","今天","想","建议","尝试","打算","推荐"]
    for terms, before, after in [
        ("AI AI AI AI GPT ChatGPT OpenAI DeepSeek Qwen", "用 使用 通过 利用 研究 训练 基于 生成式 开发 这个 一个 让 结合 借助 部署 接入 调用", "模型 写作 写文章 写代码 做什么 翻译 编程 生成图片 工具 技术 解决问题 训练 助手 的能力 处理数据 表现怎么样 应用 开发"),
        ("Python Java JavaScript TypeScript Go Rust SQL React Vue Node HTML CSS", "用 使用 编写 学习 运行 执行 这段 通过 安装 升级 熟悉", "程序 实现 脚本 写一个 写代码 写个 代码 语言 编程 版本 环境 入门 教程 项目 开发 函数"),
        ("Git GitHub Docker Linux Windows macOS VSCode Chrome Android iOS", "用 使用 在 安装 配置 打开 升级 支持 更新 下载 通过 打开", "提交 提交代码 运行 管理 仓库 项目 上 开发 环境 客户端 系统 版本 命令 服务器"),
        ("bug commit code review log test API HTTP JSON SQL", "这段 这个 一个 有个 这里的 写一段 发一下 看看 检查 修改 修复 调用 返回 处理 提交", "的问题 文档 请求 文件 数据 格式 有问题 发给我 怎么写 错误 接口 的时候"),
        ("CPU GPU CUDA PyTorch TensorFlow", "用 使用 检查 查看 测试 通过 安装 升级 更新 支持", "性能 加速 计算 训练模型 训练 版本 驱动 占用率 推理 环境 配置"),
    ]:
        for _ in range(13000):
            prefix = rng.choice(heads) if rng.random()<.68 else ""
            suffix = rng.choice(after.split()) if rng.random()<.8 else ""
            yield prefix+rng.choice(before.split())+rng.choice(terms.split())+suffix
    phrases = """你好 谢谢 谢谢你 不客气 没关系 刚刚 我们 你们 他们 哈哈 好的 不是 可以 不可以
没问题 知道了 知道 不知道 真的 今天 明天 昨天 晚上 上午 下午 现在 时间 工作 上班 下班 你好世界
一起 吃饭 等一下 一会儿 你好吗 中国 中文 英文 中英文 中英混输 混打 小鹤双拼 双拼 输入法
使用输入法 语言模型 训练模型 人工智能 深度学习 机器学习 这个问题 代码 写代码 错的 没有问题
我爱你 我爱中国 写一个程序 北京 上海 明天天气怎么样 我们一起去 你在干什么 怎么办 晚安""".split()
    for phrase in phrases:
        for _ in range(170):
            yield phrase

def split():
    seen, counts, samples = set(), collections.Counter(), collections.defaultdict(list)
    files = {k: (DATA / (k+".txt")).open("w", encoding="utf8") for k in ["talk","mdn","wiki","extra","dev"]}
    for domain, key, text in docs():
        if domain == "wiki" and counts["wiki"] > 42_000_000:
            break
        part = document_split(domain, key)
        if part == "dev" and counts["dev"] > 300_000:
            continue
        for piece in SPLIT.split(CC.convert(text)):
            piece = " ".join(piece.split())
            if not 2 <= len(piece) <= 90 or len(HAN.findall(piece)) < 2:
                continue
            norm = piece.replace(" ","")
            sig = hashlib.blake2b(norm.encode(), digest_size=12).digest()
            if sig in seen:
                continue
            seen.add(sig)
            if part == "test":
                if 3 <= len(norm) <= 18 and not re.search(r"\d|[A-Za-z] [A-Za-z]", piece):
                    group = "mix" if re.search("[A-Za-z]",piece) else domain
                    if group != "mix" or domain == "mdn":
                        samples[group].append([norm,domain,key])
                continue
            files[part].write(piece+"\n")
            counts[part] += len(piece)
    extra = set()
    for phrase in synthetic():
        files["extra"].write(phrase+"\n")
        extra.add(phrase)
        counts["extra"] += len(phrase)
    for f in files.values():
        f.close()
    rng = random.Random(171)
    # The language model folds Latin case. Reject case-only duplicates across domains too.
    blocked=set()
    for name in ("talk","wiki","extra","mdn","dev"):
        with (DATA/(name+".txt")).open(encoding="utf8") as f:
            for line in f:
                if re.search("[a-zA-Z]",line):
                    blocked.add(sentence_key(line))
    for group, rows in samples.items():
        rows[:] = [r for r in rows if r[0] not in extra and (group == "mix" or len(r[0]) <= 10)]
        rng.shuffle(rows)
        rows[:] = [r for r in rows if sentence_key(r[0]) not in blocked]
        del rows[500:]
    (DATA/"test.json").write_text(json.dumps(samples,ensure_ascii=False),encoding="utf8")
    finalize_training(DATA, counts)
    print("characters", counts,"test", {k:len(s) for k,s in samples.items()},flush=True)
    return counts

def finalize_training(data, counts):
    # Resolve case/space collisions on the training side after sampling so
    # neither the held-out documents nor their deterministic order changes.
    test = json.loads((data / "test.json").read_text(encoding="utf8"))
    held = {sentence_key(row[0]) for rows in test.values() for row in rows}
    with (data / "dev.txt").open(encoding="utf8") as f:
        held.update(map(sentence_key, f))
    chars, latin, cases = collections.Counter(), collections.Counter(), collections.defaultdict(collections.Counter)
    removed = collections.Counter()
    for name, weight in [("talk",7),("mdn",3),("wiki",1),("extra",2)]:
        path = data / (name + ".txt")
        tmp = path.with_suffix(".tmp")
        with path.open(encoding="utf8") as f, tmp.open("w", encoding="utf8") as out:
            for line in f:
                if sentence_key(line) in held:
                    counts[name] -= len(line.rstrip("\n"))
                    removed[line] += weight
                else:
                    out.write(line)
                for t in TOKEN.findall(line):
                    if HAN.fullmatch(t):
                        chars[t] += weight
                    elif not t.isdigit() and len(t) <= 24:
                        latin[t.lower()] += weight
                        cases[t.lower()][t] += weight
        tmp.replace(path)
    # Keep IDs tied to the original training vocabulary. Only clean examples
    # contribute to spelling frequencies, the lexicon and all model inputs.
    vocab = ["<s>","<unk>","<en>","<num>"]+[x for x,n in chars.most_common(6140)]
    vocab += [x for x,n in latin.most_common(2048)]
    for line, weight in removed.items():
        for t in TOKEN.findall(line):
            if HAN.fullmatch(t):
                chars[t] -= weight
            elif not t.isdigit() and len(t) <= 24:
                latin[t.lower()] -= weight
                cases[t.lower()][t] -= weight
    # The neural vocabulary is case-insensitive. Keep the observed spellings
    # separately for the lexicon, without changing token IDs or the LM input.
    out = {"vocab":vocab, "zh":(+chars).most_common(10000),
           "en":[(x,n,(+cases[x]).most_common(3)) for x,n in latin.most_common() if n>=2],
           "tech":TECH}
    (data/"counts.json").write_text(json.dumps(out,ensure_ascii=False),encoding="utf8")


def tokenize(data=DATA):
    vocab = json.loads((data/"counts.json").read_text(encoding="utf8"))["vocab"]
    ids = {w:i for i,w in enumerate(vocab)}
    sizes = {}
    for name in ["dev","talk","mdn","extra","wiki"]:
        buf = bytearray()
        with (data/(name+".txt")).open(encoding="utf8") as f:
            for line in f:
                seq = [0,0,0,0]
                for t in TOKEN.findall(line.lower()):
                    seq.append(ids.get(t, 1 if t >= "一" else 3 if t.isdigit() else 2))
                buf.extend(np.asarray(seq,dtype="<u2").tobytes())
        (data/(name+".bin")).write_bytes(buf)
        sizes[name] = len(buf)//2
        print(name,sizes[name],flush=True)
    return sizes

if __name__ == "__main__":
    ensure_directories()
    meta = {"characters": split(), "tokens_with_padding": tokenize()}
    (REPORTS/"corpus.json").write_text(json.dumps(meta,indent=2),encoding="utf8")
