"""Learn to select one Han character from its Xiaohe competitors in context."""
import hashlib
import json

import numpy as np
import torch
from torch import nn

from paths import CHECKPOINTS, MODEL, PROCESSED, REPORTS
from train import DEVICE, V, corpus

SEED, STEPS, BATCH = 914, 20_000, 4096
EMBED, HIDDEN = 128, 320


def competitors(vocab, readings):
    """Use the union of readings for a polyphone. Zero pads the masked logits."""
    ids = {token: i for i, token in enumerate(vocab)}
    groups = [set() for _ in vocab]
    for keys, words in readings.items():
        if len(keys) != 2:
            continue
        group = {ids[w] for w, _ in words if len(w) == 1 and w in ids}
        for token in group:
            groups[token].update(group)
    result = np.zeros((len(vocab), max(map(len, groups))), dtype=np.int32)
    for i, group in enumerate(groups):
        if len(group) > 1:
            result[i, :len(group)] = [i] + sorted(group - {i})
    return result


def train():
    torch.manual_seed(SEED)
    torch.set_num_threads(5)
    vocab = json.loads((PROCESSED / "counts.json").read_text(encoding="utf8"))["vocab"]
    if len(vocab) != V:
        raise ValueError("Cloze vocabulary size mismatch")
    lexicon = json.loads((MODEL / "lexicon.json").read_bytes())
    groups = competitors(vocab, lexicon["cn"])
    if not groups.shape[1]:
        raise ValueError("Missing Xiaohe readings")
    choices = torch.from_numpy(groups).to(DEVICE)
    tokens, pos = corpus([("talk", 8), ("mdn", 3), ("wiki", 1), ("extra", 2)])
    pos = pos[choices[:, 0][tokens[pos]] != 0]
    if not len(pos):
        raise ValueError("No competing Han characters in training data")
    # Four padding tokens separate clauses. Never include the target itself.
    tokens = nn.functional.pad(tokens, (0, 4))
    window = torch.tensor([-4, -3, -2, -1, 1, 2, 3, 4], device=DEVICE)
    embed = nn.Embedding(V, EMBED, device=DEVICE)
    layers = nn.Sequential(nn.Linear(8*EMBED, HIDDEN), nn.ReLU(), nn.Dropout(.15),
                           nn.Linear(HIDDEN, HIDDEN), nn.ReLU()).to(DEVICE)
    output = nn.Linear(HIDDEN, V, device=DEVICE)
    nn.init.normal_(embed.weight, std=.05)
    nn.init.normal_(output.weight, std=.04)
    optimizer = torch.optim.AdamW([embed.weight, output.weight, output.bias, *layers.parameters()],
                                  lr=.0025, fused=DEVICE == "cuda")
    history, losses = [], []
    for step in range(1, STEPS+1):
        optimizer.param_groups[0]["lr"] = .0025 * min(1, step/400) * min(1, (STEPS+500-step)/9000)
        p = pos[torch.randint(len(pos), (BATCH,), device=DEVICE)]
        x = tokens[p[:, None] + window]
        ids = choices[tokens[p]]
        optimizer.zero_grad(set_to_none=True)
        with torch.autocast(device_type=DEVICE, dtype=torch.bfloat16, enabled=DEVICE == "cuda"):
            logits = output(layers(embed(x).flatten(1))).gather(1, ids.long())
            loss = -logits.float().masked_fill(ids == 0, -torch.inf).log_softmax(1)[:, 0].mean()
        loss.backward()
        optimizer.step()
        losses.append(loss.detach())
        if step % 1000 == 0:
            mean = torch.stack(losses).mean().item()
            if not np.isfinite(mean):
                raise ValueError("Non-finite cloze loss")
            history.append(mean)
            losses.clear()
            print(step, mean, flush=True)

    tmp = CHECKPOINTS / "cloze.pt.tmp"
    torch.save({"vocab": vocab, "embedding": embed.weight.detach().cpu(),
                "input": layers[0].cpu().state_dict(), "hidden": layers[3].cpu().state_dict(),
                "output": output.cpu().state_dict()}, tmp)
    tmp.replace(CHECKPOINTS / "cloze.pt")
    report = dict(seed=SEED, steps=STEPS, batch=BATCH, history=history,
                  competitorsSha256=hashlib.sha256(groups.astype("<i4", copy=False)).hexdigest(), targets=len(pos))
    (REPORTS / "cloze-training.json").write_text(json.dumps(report, indent=2)+"\n", encoding="utf8")


if __name__ == "__main__":
    train()
