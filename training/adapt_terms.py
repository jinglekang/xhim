"""Teach technical continuations without changing the scores of Chinese-only paths."""
import json
import random
import re

import torch

from paths import CHECKPOINTS, PROCESSED as DATA, REPORTS
from train import C, DEVICE, V, NeuralLM, save_checkpoint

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


def adapt():
    meta = json.loads((REPORTS / "train.json").read_text(encoding="utf8"))
    if "term_adaptation" in meta:
        raise ValueError("Use a fresh training checkpoint before adapting terms")
    torch.manual_seed(SEED)
    torch.set_num_threads(4)
    lm = NeuralLM().to(DEVICE)
    checkpoint = torch.load(CHECKPOINTS / "lm.pt", map_location=DEVICE, weights_only=True)
    lm.load_state_dict(checkpoint["state_dict"])
    lm.output.requires_grad_(False)
    vocab = checkpoint["vocab"]
    ids = {s: i for i, s in enumerate(vocab)}
    selected = {ids[s.lower()] for s in TERMS}
    rows = []
    samples = examples()
    for text in samples:
        seq = [0] * C
        for token in TOKEN.findall(text.lower()):
            seq.append(ids.get(token, 1 if token >= "一" else 2))
            if selected.intersection(seq[-C-1:-1]):
                rows.append(seq[-C-1:])
    data = torch.tensor(rows, device=DEVICE)
    original = lm.context.weight.detach().clone()
    keep = torch.zeros(C*V, dtype=torch.bool, device=DEVICE)
    for i in selected:
        keep[i::V] = True
    # No weight decay or momentum on frozen rows, including all Chinese tokens.
    opt = torch.optim.Adam([lm.context.weight], lr=0.018)
    for step in range(240):
        batch = data[torch.randint(len(data), (768,), device=DEVICE)]
        opt.zero_grad(set_to_none=True)
        nll, err = lm(batch[:, :C], batch[:, C])
        loss = nll + 0.08 * err
        loss.backward()
        lm.context.weight.grad[~keep] = 0
        opt.step()
    if not torch.equal(original[~keep], lm.context.weight.detach()[~keep]) or not torch.isfinite(loss):
        raise RuntimeError("Invalid adaptation")
    meta["term_adaptation"] = dict(terms=list(TERMS), seed=SEED, steps=step+1, batch=768,
                                   samples=len(samples), targets=len(rows), rows=int(keep.sum()))
    print(meta["term_adaptation"])
    save_checkpoint(lm, meta, vocab)


if __name__ == "__main__":
    adapt()
