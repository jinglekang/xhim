"""Fit a conditional output layer for competing two-syllable words."""
import hashlib
import json

import numpy as np
import torch

from training.corpus.contexts import TRAIN
from training.device import DEVICE
from training.paths import CHECKPOINTS, REPORTS
from training.recall.ngram import C

SEED = 713
EPOCHS = 8


def train():
    torch.manual_seed(SEED)
    torch.set_num_threads(4)
    lm = torch.load(CHECKPOINTS / "lm.pt", map_location="cpu", weights_only=True)
    tokens = {s: i for i, s in enumerate(lm["vocab"])}
    frozen = lm["state_dict"]["context.weight"].to(DEVICE)
    groups = json.loads(TRAIN.read_text(encoding="utf8"))
    labels, alternatives, rows = [], [], []
    width = max(map(len, groups.values()))
    for key, group in groups.items():
        ids = list(range(len(labels)+1, len(labels)+1+len(group)))
        for i, (word, contexts) in enumerate(group.items()):
            labels.append(key+word)
            alternatives.append([ids[i]]+ids[:i]+ids[i+1:]+[0]*(width-len(ids)))
            for ctx, count in contexts.items():
                seq = [tokens.get(ch, 1) for ch in ctx]
                rows.append([len(labels)-1, min(count, 4)] + [0]*(C-len(seq)) + seq)
    examples = torch.from_numpy(np.asarray(rows, dtype=np.int32)).to(DEVICE)
    candidates = torch.tensor(alternatives, device=DEVICE)
    # Freeze the original encoder. The auxiliary logits compete only within
    # one spelling, so this stage cannot change the base language model.
    layer = torch.nn.Embedding(len(labels)+1, frozen.shape[1], padding_idx=0, device=DEVICE)
    torch.nn.init.zeros_(layer.weight)
    opt = torch.optim.AdamW(layer.parameters(), lr=.004, fused=DEVICE == "cuda")
    offsets = torch.arange(C, device=DEVICE)*len(tokens)
    for epoch in range(EPOCHS):
        losses = []
        for idx in torch.randperm(len(examples), device=DEVICE).split(2048):
            batch = examples[idx]
            ids = candidates[batch[:, 0]]
            h = frozen[batch[:, 2:]+offsets].sum(1).relu()
            logits = (layer(ids)*h[:, None, :]).sum(2).masked_fill(ids == 0, -torch.inf)
            loss = -(logits.log_softmax(1)[:, 0]*batch[:, 1].float().sqrt()).mean()
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            losses.append(loss.detach())
        print(epoch+1, torch.stack(losses).mean().item(), flush=True)
    weight = layer.weight[1:].detach().cpu()
    if not torch.isfinite(weight).all():
        raise ValueError("Invalid homophone weights")
    tmp = CHECKPOINTS / "context.pt.tmp"
    torch.save({"labels":labels, "weight":weight, "vocab":lm["vocab"]}, tmp)
    tmp.replace(CHECKPOINTS / "context.pt")
    meta = dict(seed=SEED, epochs=EPOCHS, windows=len(rows), groups=len(groups), words=len(labels),
                sha256=hashlib.sha256(TRAIN.read_bytes()).hexdigest())
    (REPORTS / "context-training.json").write_text(json.dumps(meta, indent=2)+"\n", encoding="utf8")


if __name__ == "__main__":
    train()
