"""Teach technical continuations without changing the scores of Chinese-only paths."""
import argparse
from collections import Counter
import json
import random
import re

import numpy as np
import torch

from training.corpus.dictionaries import load_dictionary
from training.device import DEVICE
from training.paths import CHECKPOINTS, PROCESSED as DATA, REPORTS
from training.recall.ngram import C, V, NeuralLM, save_checkpoint

TERMS = ("AI", "GPT", "ChatGPT", "OpenAI", "DeepSeek", "Qwen")
HEADS = [""] * 6 + "我用 用 使用 这是 新的 这个 最新的 通过 有关 基于 训练 部署 开发 研究 接入 调用 国产 生成式".split()
TAILS = """大模型 大模型 大模型训练 大模型推理 大模型应用 大模型部署 大模型开发
大模型技术 大模型的能力 大语言模型 语言模型 多模态模型 模型 模型训练 模型推理
智能体 智能助手 助手 编程 编程助手 写代码 写作 生成图片 绘画 问答 技术 工具
生成内容 训练 推理 应用 开发 代码 输入法 搜索 翻译 对话 算力 接口 服务""".split()
TOKEN = re.compile(r"[一-鿿]|[a-z][a-z0-9]*|[0-9]+")
SEED = 615


def examples():
    rng = random.Random(SEED)
    terms = {s.lower() for s in TERMS}
    # Replay existing uses of each term so new collocations do not replace them.
    with (DATA / "extra.txt").open(encoding="utf8") as f:
        replay = [s.strip() for s in f if terms.intersection(TOKEN.findall(s.lower()))]
    fresh = [head + term + tail for head in HEADS for term in TERMS for tail in TAILS]
    return fresh + rng.choices(replay, k=len(fresh))


def dictionary_examples(mixed):
    """Require more than an isolated pair of phrases before changing an English row."""
    tokens = {s: re.search("[a-z]+", s.lower())[0] for s in mixed}
    support = Counter(tokens.values())
    samples = [s for s, token in tokens.items() if support[token] >= 3]
    return samples, {t: support[t] for t in sorted(support) if support[t] >= 3}


def replay_rows(selected):
    """Draw natural continuations without crossing the four-token sentence padding."""
    rows = []
    for name in ("talk", "mdn", "extra"):
        tokens = np.fromfile(DATA / (name + ".bin"), dtype="<u2")
        hits = np.flatnonzero(np.isin(tokens, sorted(selected)))
        offsets = hits[:, None] + np.arange(1, C + 1)
        offsets = np.unique(offsets[(offsets >= C) & (offsets < len(tokens))])
        offsets = offsets[tokens[offsets] != 0]
        rows.append(np.lib.stride_tricks.sliding_window_view(tokens, C+1)[offsets-C])
    return torch.as_tensor(np.concatenate(rows).astype("int64"), device=DEVICE)


def adapt(dictionary=False):
    meta = json.loads((REPORTS / "train.json").read_text(encoding="utf8"))
    stage = "dictionary_adaptation" if dictionary else "term_adaptation"
    if stage in meta or dictionary != ("term_adaptation" in meta):
        raise ValueError("Adapt base terms once, then dictionary continuations once")
    torch.manual_seed(SEED)
    torch.set_num_threads(4)
    lm = NeuralLM().to(DEVICE)
    checkpoint = torch.load(CHECKPOINTS / "lm.pt", map_location=DEVICE, weights_only=True)
    lm.load_state_dict(checkpoint["state_dict"])
    lm.output.requires_grad_(False)
    vocab = checkpoint["vocab"]
    ids = {s: i for i, s in enumerate(vocab)}
    if dictionary:
        dictionary_data, report = load_dictionary()
        samples, support = dictionary_examples(dictionary_data["mixed"])
        terms = list(support)
        if not terms:
            raise ValueError("No eligible English continuations")
        del dictionary_data
    else:
        samples, terms = examples(), list(TERMS)
    selected = {ids[s.lower()] for s in terms}
    rows = []
    for text in samples:
        seq = [0] * C
        for token in TOKEN.findall(text.lower()):
            seq.append(ids.get(token, 1 if token >= "一" else 2))
            if selected.intersection(seq[-C-1:-1]):
                rows.append(seq[-C-1:])
    data = torch.tensor(rows, device=DEVICE)
    if dictionary:
        replay = replay_rows(selected)
    original = lm.context.weight.detach().clone()
    keep = torch.zeros(C*V, dtype=torch.bool, device=DEVICE)
    for i in selected:
        keep[i::V] = True
    # No weight decay or momentum on frozen rows, including all Chinese tokens.
    opt = torch.optim.Adam([lm.context.weight], lr=.004 if dictionary else .018)
    for step in range(120 if dictionary else 240):
        batch = data[torch.randint(len(data), (192 if dictionary else 768,), device=DEVICE)]
        if dictionary:
            batch = torch.cat([batch, replay[torch.randint(len(replay), (576,), device=DEVICE)]])
        opt.zero_grad(set_to_none=True)
        nll, err = lm(batch[:, :C], batch[:, C])
        loss = nll + 0.08 * err
        if dictionary:
            # Limit drift of short English prefixes shared by many unrelated sentences.
            loss = loss + 4 * (lm.context.weight[keep] - original[keep]).square().mean()
        loss.backward()
        lm.context.weight.grad[~keep] = 0
        opt.step()
    if dictionary:
        # A handful of phrases is weak evidence for changing all uses of an abbreviation.
        trust = torch.zeros(C*V, 1, device=DEVICE)
        for term in terms:
            trust[ids[term]::V] = support[term] / (support[term] + 8)
        with torch.no_grad():
            lm.context.weight.copy_(original.lerp(lm.context.weight, trust))
    if not torch.equal(original[~keep], lm.context.weight.detach()[~keep]) or not torch.isfinite(loss):
        raise RuntimeError("Invalid adaptation")
    meta[stage] = dict(terms=terms, seed=SEED, steps=step+1, batch=768,
                       samples=len(samples), targets=len(rows), rows=int(keep.sum()))
    if dictionary:
        meta[stage]["replay"] = len(replay)
        meta[stage]["dictionary_sha256"] = report["sha256"]
    print(stage, len(terms), "tokens,", len(samples), "samples,", len(rows), "targets")
    save_checkpoint(lm, meta, vocab)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--dictionary", action="store_true", help="Adapt public mixed terms after base terms")
    adapt(parser.parse_args().dictionary)
