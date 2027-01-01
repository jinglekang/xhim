"""Fit a short Chinese word scorer from the full pronunciation dictionary."""
import json
import math

import torch

from training.corpus.dictionaries import LENGTHS, held_out, load_dictionary
from training.device import DEVICE
from training.paths import CHECKPOINTS, PROCESSED, REPORTS, ensure_directories

SEED = 316
DIM = 320
EPOCHS = 80
BATCH = 2048


def examples():
    groups = {n: [] for n in LENGTHS}
    data, report = load_dictionary()
    for word, keys, freq, _ in data["words"]:
        seq = tuple(keys[i:i+2] for i in range(0, len(keys), 2))
        groups[len(word)].append((word, seq, freq))
    return groups, report["sha256"]


def reading_support(groups):
    # A common word can contain a character rarely seen in running text.
    # Keep its evidence specific to the pronunciation used by that word.
    support = {}
    for group in groups.values():
        for word, seq, freq in group:
            for char, key in zip(word, seq, strict=True):
                reading = key + char
                support[reading] = max(support.get(reading, 0), freq)
    return support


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
        words = torch.tensor([[ids[k+c] for c, k in zip(w, seq)] for w, seq, _ in group],
                             device=DEVICE)
        codes = torch.tensor([[keys[k] for k in seq] for _, seq, _ in group], device=DEVICE)
        target = torch.tensor([min(12., 8. + math.log(freq/800)) for _, _, freq in group],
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
    # For longer names also penalize novel combinations of familiar word fragments.
    if n > 2:
        neg[:, 3:6] = gold[torch.randint(b, (b, 3), device=DEVICE)]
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
    cn = json.loads((PROCESSED / "lexicon.json").read_text(encoding="utf8"))["cn"]
    excluded = held_out()
    groups, digest = examples()
    support = reading_support(groups)
    vocab = sorted(support)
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
    torch.save({"weight": embedding.weight.detach().cpu(), "vocab": vocab,
                "support": [support[r] for r in vocab]}, tmp)
    tmp.replace(CHECKPOINTS / "words.pt")
    info = dict(dictionary_sha256=digest, samples=counts, dim=DIM, seed=SEED, epochs=EPOCHS, batch=BATCH)
    (REPORTS / "words.json").write_text(json.dumps(info, indent=2)+"\n", encoding="utf8")


if __name__ == "__main__":
    train()
