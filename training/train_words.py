"""Fit a short Chinese word scorer from a pronunciation dictionary, without shipping its rows."""
from functools import lru_cache
import json
import math
import random
import re

import torch
from pypinyin.contrib.tone_convert import to_normal

from fetch import SOURCES, verify
from flypy import syllable
from paths import CHECKPOINTS, MODEL, PROCESSED, RAW, REPORTS, ensure_directories
from train import DEVICE

SOURCE = "jichu.dict.yaml"
SEED = 316
DIM = 192
MIN_FREQ = {2: 100, 3: 800, 4: 1000}
LENGTHS = (2, 3, 4)
EPOCHS = 80
BATCH = 2048


@lru_cache(None)
def key(reading):
    return syllable(to_normal(reading))


def entries(lines, excluded):
    """Use dictionary pronunciations. Reject missing frequencies and misaligned syllables."""
    for line in lines:
        fields = line.rstrip("\r\n").split("\t")
        if len(fields) != 3:
            continue
        text, pinyin, count = fields
        if not re.fullmatch("[一-鿿]{2,4}", text) or text in excluded or not count.isdecimal():
            continue
        freq = int(count)
        if freq < MIN_FREQ[len(text)]:
            continue
        keys = tuple(key(py) for py in pinyin.split())
        if len(keys) == len(text) and all(keys):
            yield text, keys, freq


def held_out():
    return {text for split in ("dev", "test")
            for group in json.loads((PROCESSED / f"{split}_keys.json").read_text(encoding="utf8")).values()
            for _, text in group}


def examples(cn, excluded):
    valid = {k + w for k, rows in cn.items() if len(k) == 2 for w, _ in rows}
    path = RAW / SOURCE
    digest = verify(path, SOURCE, json.loads(SOURCES.read_text())[SOURCE], False)
    groups = {n: {} for n in LENGTHS}
    with path.open(encoding="utf8") as source:
        for word, keys, freq in entries(source, excluded):
            if all(k + c in valid for c, k in zip(word, keys)):
                group = groups[len(word)]
                if word not in group or freq > group[word][1]:
                    group[word] = (keys, freq)
    vocab = sorted({k+c for group in groups.values() for word, (keys, _) in group.items()
                    for c, k in zip(word, keys)})
    return groups, vocab, digest


def sample_coverage(groups, cn):
    """Measure recall of training words that have no direct edge in the shipped index."""
    known = {key: {w for w, _ in rows} for key, rows in cn.items()}
    rng = random.Random(393)
    sample = {}
    for n, group in groups.items():
        pool = [("".join(seq), w) for w, (seq, freq) in group.items()
                if freq >= 500 and w not in known.get("".join(seq), ())]
        sample[f"word{n}"] = rng.sample(pool, 500)
    return sample


def packed(ids, size):
    result = ids[..., 0]
    for i in range(1, ids.shape[-1]):
        result = result * size + ids[..., i]
    return result


def batches(groups, vocab, cn, excluded):
    """Prepare same-key substitutions. Never label a known or held-out word as a negative."""
    ids = {s: i for i, s in enumerate(vocab)}
    chars = {c: i for i, c in enumerate(sorted({s[2] for s in vocab}))}
    char_ids = torch.tensor([chars[s[2]] for s in vocab], device=DEVICE)
    known = {w for entries in cn.values() for w, _ in entries if len(w) in LENGTHS}
    known.update(excluded)
    alternatives = {}
    for k, values in cn.items():
        if len(k) == 2:
            choices = [ids[k+w] for w, _ in values if k+w in ids][:32]
            if choices:
                alternatives[k] = choices
    keys = {k: i for i, k in enumerate(alternatives)}
    # Draw more often from the common characters actually reached by the beam.
    choices = torch.tensor([[pool[min(int(len(pool)*(i/64)**2), len(pool)-1)]
                             for i in range(64)] for pool in alternatives.values()], device=DEVICE)
    for n, group in groups.items():
        words = torch.tensor([[ids[k+c] for c, k in zip(w, seq)] for w, (seq, _) in group.items()],
                             device=DEVICE)
        codes = torch.tensor([[keys[k] for k in seq] for seq, _ in group.values()], device=DEVICE)
        target = torch.tensor([min(12., 8. + math.log(freq/800)) for _, freq in group.values()],
                              device=DEVICE)
        blocked = torch.tensor([[chars[c] for c in w] for w in known if len(w) == n and all(c in chars for c in w)],
                               device=DEVICE)
        blocklist = packed(torch.cat([char_ids[words], blocked]), len(ids)).sort().values
        yield words, codes, target, choices, blocklist, char_ids


def train_batch(embedding, batch, idx, size):
    words, codes, targets, choices, known, char_ids = batch
    gold = words[idx]
    b, n = gold.shape
    shape = (b, 12, n)
    neg = choices[codes[idx, None], torch.randint(64, shape, device=DEVICE)]
    # Half the examples differ in a single syllable position.
    pos = torch.randint(n, (b, 6, 1), device=DEVICE)
    neg[:, :6] = torch.where(torch.arange(n, device=DEVICE) == pos, neg[:, :6], gold[:, None])
    query = packed(char_ids[neg], size)
    keep = known[torch.searchsorted(known, query).clamp_max(len(known)-1)] != query
    candidates = torch.cat([gold[:, None], neg], dim=1)
    factors = embedding(candidates + torch.arange(n, device=DEVICE)*size)
    scores = factors.prod(dim=2).sum(-1)
    positive = (scores[:, 0] - targets[idx]).square().mean()
    negative = scores[:, 1:].square() * keep
    return positive + negative.mean() * 2 + negative.amax(1).mean() * .5


def train():
    ensure_directories()
    torch.set_num_threads(4)
    torch.manual_seed(SEED)
    cn = json.loads((MODEL / "lexicon.json").read_text(encoding="utf8"))["cn"]
    excluded = held_out()
    groups, vocab, digest = examples(cn, excluded)
    counts = {n: len(words) for n, words in groups.items()}
    print("Dictionary positives", counts, flush=True)
    data = list(batches(groups, vocab, cn, excluded))
    embedding = torch.nn.Embedding(len(vocab)*max(LENGTHS), DIM, device=DEVICE)
    torch.nn.init.normal_(embedding.weight, std=.22)
    opt = torch.optim.AdamW(embedding.parameters(), lr=.012, fused=DEVICE == "cuda")
    for epoch in range(EPOCHS):
        if epoch in (EPOCHS // 2, EPOCHS * 3 // 4, EPOCHS * 9 // 10):
            opt.param_groups[0]["lr"] *= .35
        batches_left = [(batch, ids) for batch in data
                        for ids in torch.randperm(len(batch[0]), device=DEVICE).split(BATCH)]
        losses = []
        for i in torch.randperm(len(batches_left)).tolist():
            batch, indices = batches_left[i]
            opt.zero_grad(set_to_none=True)
            loss = train_batch(embedding, batch, indices, len(vocab))
            loss.backward()
            opt.step()
            losses.append(loss.detach())
        if (epoch+1) % 5 == 0:
            print(epoch+1, torch.stack(losses).mean().item(), flush=True)
    if not torch.isfinite(embedding.weight).all():
        raise ValueError("Invalid word weights")
    tmp = CHECKPOINTS / "words.pt.tmp"
    torch.save({"weight": embedding.weight.detach().cpu(), "vocab": vocab}, tmp)
    tmp.replace(CHECKPOINTS / "words.pt")
    info = dict(sha256=digest, samples=counts, dim=DIM, seed=SEED, epochs=EPOCHS, batch=BATCH)
    (REPORTS / "words.json").write_text(json.dumps(info, indent=2)+"\n", encoding="utf8")


if __name__ == "__main__":
    train()
