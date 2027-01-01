"""Train with packed independent windows and budget by predicted tokens."""

import argparse
import json
import math
import time
from pathlib import Path

import numpy as np
import torch
from torch.nn import functional as F

from training.device import DEVICE
from training.sentence.sequence_data import END, PAD, PAUSE, VALID_SOURCES
from training.sentence.transformer import LENGTH, LOG_Z, Transformer


def packs(tokens, offsets, width):
    """Map each original (input, target) pair to one packed position."""
    if width < LENGTH:
        raise ValueError("Packing width is smaller than the training window")
    lengths = np.diff(offsets).astype(np.int32) - 1
    if not len(lengths) or lengths.min() <= 0 or lengths.max() > LENGTH:
        raise ValueError("Expected nonempty, bounded training windows")
    # Assign whole examples to fixed-width blocks, preserving their order.
    first = np.empty(len(lengths), dtype=np.int64)
    used = blocks = 0
    for i, length in enumerate(lengths.tolist()):
        if used + length > width:
            blocks += 1
            used = 0
        first[i] = blocks * width + used
        used += length

    total = (blocks + 1) * width
    result = np.zeros((3, total), dtype=np.int16)
    for start in range(0, len(first), 200000):
        sl = slice(start, start + 200000)
        spans = lengths[sl]
        pos = np.arange(spans.sum()) - np.repeat(np.cumsum(spans) - spans, spans)
        orig = pos + np.repeat(offsets[:-1][sl], spans)
        dest = pos + np.repeat(first[sl], spans)
        result[0, dest] = tokens[orig]
        result[1, dest] = tokens[orig + 1]
        result[2, dest] = pos
    return result.reshape(3, -1, width)


class Corpus:
    def __init__(self, path, width):
        with np.load(path) as data:
            tokens, offsets = data["tokens"], data["offsets"]
            packed = packs(tokens, offsets, width)
            self.tokens = int(offsets[-1]) - len(offsets) + 1
            self.examples = len(offsets) - 1
        self.rows = torch.from_numpy(packed).to(DEVICE)
        self.size = self.rows.size(1)

    def sample(self, n):
        return self.rows.index_select(1, torch.randint(self.size, (n,), device=DEVICE))


def terms(logits, labels):
    labels = labels.flatten()
    logits = logits.flatten(0, 1).float()
    pick = logits.gather(1, labels[:, None]).squeeze(1)
    nll = -F.log_softmax(logits, -1).gather(1, labels[:, None]).squeeze(1)
    log_z = pick + nll
    return nll, (log_z - LOG_Z).square(), log_z


def loss(logits, labels):
    nll, err, _ = terms(logits, labels)
    weight = labels.flatten().ne(PAD)
    n = weight.sum()
    return torch.stack(((nll * weight).sum() / n, (err * weight).sum() / n, n))


def validation_sets(path, width):
    with np.load(path) as data:
        tokens, offsets = data["tokens"], data["offsets"]
        ends = data["source_ends"].tolist()
    if len(ends) != len(VALID_SOURCES) or ends[-1] != len(offsets) - 1:
        raise ValueError("Invalid validation source boundaries")
    result = {}
    start = 0
    for name, end in zip(VALID_SOURCES, ends):
        if end <= start:
            raise ValueError(f"Empty validation source: {name}")
        rows = packs(tokens, offsets[start : end + 1], width)
        result[name] = torch.from_numpy(rows).to(DEVICE).long()
        start = end
    return result


@torch.no_grad()
def evaluate(model, sources, batch):
    # Sum the losses and counts before averaging. Sources and final batches differ in size.
    totals = {}
    for name, rows in sources.items():
        total = torch.zeros(8, device=rows.device, dtype=torch.float64)
        for chunk in rows.split(batch, dim=1):
            inputs, labels, pos = chunk.unbind()
            with torch.autocast(
                device_type=rows.device.type, dtype=torch.bfloat16, enabled=rows.is_cuda
            ):
                logits = model(inputs, positions=pos)
            nll, err, log_z = terms(logits, labels)
            # The scorer accepts either boundary. Evaluate their probability sum.
            bounds = logits.flatten(0, 1)[:, END:PAUSE + 1].float()
            stop_nll = log_z - torch.logsumexp(bounds, dim=1)
            del logits
            gold = labels.flatten()
            valid, end, pause = gold.ne(PAD), gold.eq(END), gold.eq(PAUSE)
            metrics = (
                (nll * valid).sum(),
                (err * valid).sum(),
                valid.sum(),
                (nll * end).sum(),
                end.sum(),
                (nll * pause).sum(),
                pause.sum(),
                (stop_nll * (end | pause)).sum(),
            )
            total.add_(torch.stack(metrics).double())
        totals[name] = total
    totals["all"] = torch.stack(list(totals.values())).sum(0)
    report = {}
    for name, total in totals.items():
        nll, err, n, end, ends, pause, pauses, stop = total.tolist()
        if not n or not math.isfinite(nll + err):
            raise FloatingPointError(f"Invalid validation loss for {name}")
        report[name] = dict(
            tokens=int(n), nll=round(nll / n, 5), logz_rmse=round(math.sqrt(err / n), 5),
            ends=int(ends), end_nll=round(end / ends, 5) if ends else None,
            pauses=int(pauses), pause_nll=round(pause / pauses, 5) if pauses else None,
            stop_nll=round(stop / (ends + pauses), 5) if ends + pauses else None,
        )
    return report


def evaluate_checkpoint(directory, checkpoint, width, batch):
    from training.sentence.rescore import load

    model, info, _ = load(checkpoint)
    if info["vocab"] != json.loads((directory / "vocab.json").read_bytes()):
        raise ValueError("Checkpoint and validation data use different token IDs")
    return evaluate(model.to(DEVICE), validation_sets(directory / "dev.npz", width), batch)


def schedule(pools, batch, sampling, names=()):
    # Freeze the reference quotas across tokenizers. A four-step cycle permits
    # fractional source counts without changing batch size or model updates.
    if sampling == "tempered":
        # Hold the synthetic share at 2/96. Temper only the natural domains.
        weights = np.array([p.size for p in pools[:-1]], dtype=float) ** 0.70
        ratio, period = [*(94 * weights / weights.sum()), 2], 4
    elif sampling == "balanced":
        if tuple(names) == ("talk", "dialogue", "lccc", "news", "wiki", "mdn", "code", "extra"):
            # Balance colloquial chat with encyclopedia, news, and tech/mixed coverage.
            ratio, period = [6, 15, 14, 10, 29, 12, 8, 2], 1
        elif tuple(names) == ("talk", "dialogue", "news", "wiki", "mdn", "code", "extra"):
            # Keep core domains well-represented while blending modern news and code.
            ratio, period = [7, 25, 14, 28, 12, 8, 2], 1
        else:
            # Keep dialogue and wiki well covered without starving talk or MDN.
            weights = np.array([p.size for p in pools[:-1]], dtype=float) ** 0.40
            ratio, period = [*(94 * weights / weights.sum()), 2], 4
    elif sampling == "reference":
        ratio, period = [11, 28, 34, 21, 2], 1
    elif sampling == "sentence":
        ratio = np.array([p.size / p.examples for p in pools]) * [21, 29, 46, 26, 6]
        period = 1
    else:
        raise ValueError(f"Unknown sampling policy: {sampling}")
    cumulative = np.cumsum([0, *ratio]) * batch / sum(ratio)
    totals = np.rint(np.arange(period + 1)[:, None] * cumulative).astype(int)
    counts = np.diff(np.diff(totals, axis=0), axis=1)
    if counts.min() <= 0 or not np.all(counts.sum(axis=1) == batch):
        raise ValueError("Batch is too small to represent every domain")
    return counts.tolist()


def initialize(model, vocab, source, dest, seed):
    """Return the already supervised positions. A second stage has its own sampler and schedule."""
    if source is None:
        return 0
    if source.resolve() == dest.resolve():
        raise ValueError("Use a new destination to preserve the pretraining control")
    state = torch.load(source, map_location="cpu", weights_only=True)
    if state["vocab"] != vocab or "cross_layout" in state:
        raise ValueError("Expected a pretraining checkpoint with identical token IDs")
    if state["seed"] == seed:
        raise ValueError("Use a new sampling seed for the additional training stage")
    done = state["history"][-1]["tokens"]
    if not isinstance(done, int) or done < 1:
        raise ValueError("Missing supervised token count")
    model.load_state_dict(state["net"])
    return done


def train(
    directory,
    dest,
    budget,
    batch,
    width,
    layers,
    seed,
    dim=384,
    expansion=3,
    fast=False,
    initial=None,
    sampling="sentence",
):
    if budget < 1 or batch < 1 or layers < 1 or dim < 64 or dim % 64 != 0 or expansion < 1:
        raise ValueError("Budget, batch size, layer count, dim (multiple of 64) and expansion must be positive")
    dest.parent.mkdir(parents=True, exist_ok=True)
    begin = time.perf_counter()
    torch.set_num_threads(3)
    torch.manual_seed(seed)
    vocab = json.loads((directory / "vocab.json").read_bytes())
    required = ("talk", "dialogue", "wiki", "mdn", "extra")
    missing = [k for k in required if not (directory / f"{k}.npz").is_file()]
    if missing:
        raise FileNotFoundError(f"Missing required training pools in {directory}: {missing}")
    names = [
        k for k in ("talk", "dialogue", "lccc", "news", "wiki", "mdn", "code", "extra")
        if (directory / f"{k}.npz").is_file()
    ]
    pools = [Corpus(directory / f"{k}.npz", width) for k in names]
    valid = validation_sets(directory / "dev.npz", width)
    cycle = schedule(pools, batch, sampling, names)
    avg = sum(c * p.tokens / p.size for p, c in zip(pools, np.mean(cycle, axis=0)))
    model = Transformer(len(vocab), dim, layers, expansion).to(DEVICE)
    previous = initialize(model, vocab, initial, dest, seed)
    if previous >= budget:
        raise ValueError("The cumulative budget must exceed the initial checkpoint count")
    peak_lr = (0.0003 if previous else 0.0015) * (384 / dim) ** 0.5
    opt = torch.optim.AdamW(
        model.parameters(), lr=0.001, betas=(0.9, 0.95), weight_decay=0.06, fused=DEVICE == "cuda"
    )
    info = dict(
        width=dim,
        layers=layers,
        expansion=expansion,
        batch=batch,
        sampling=sampling,
        sources=names,
        cycle=cycle,
        pack=width,
        seed=seed,
        fast=fast,
        budget=budget,
        previous=previous,
        peak_lr=peak_lr,
        parameters=sum(p.numel() for p in model.parameters()),
    )
    print(
        {
            **info,
            "expected_tokens": round(avg),
            "max": batch * width,
            "preparation": time.perf_counter() - begin,
        },
        flush=True,
    )
    history = []
    if fast:
        from training.sentence.packed_loss import fast_loss

    def compute(data):
        inputs, labels, pos = data.unbind()
        with torch.autocast(device_type=DEVICE, dtype=torch.bfloat16, enabled=DEVICE == "cuda"):
            logits = model(inputs, positions=pos)
        if fast:
            return fast_loss(logits, labels)
        metrics = loss(logits, labels)
        return metrics[0] + 0.025 * metrics[1], metrics.detach()

    tic = time.perf_counter()
    stats = torch.zeros(3, device=DEVICE, dtype=torch.float64)
    step, predicted = 0, previous
    while predicted < budget:
        count = min(250, max(1, int((budget - predicted) / avg)))
        if step < 100:
            count = min(10 if step == 0 else 90, count)
        for _ in range(count):
            step += 1
            counts = cycle[(step - 1) % len(cycle)]
            data = torch.cat([p.sample(n) for p, n in zip(pools, counts)], dim=1).long()
            lr = peak_lr * min(1.0, step / 250)
            opt.param_groups[0]["lr"] = lr * (
                0.55 + 0.45 * math.cos(min(1.0, step * avg / (budget - previous)) * math.pi)
            )
            opt.zero_grad(set_to_none=True)
            objective, values = compute(data)
            stats.add_(values.double())
            objective.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            opt.step()
        nll, err, actual = stats.tolist()
        stats.zero_()
        predicted += int(actual)
        if not math.isfinite(err + nll):
            raise FloatingPointError(step)
        done = predicted >= budget
        validate = done or step == 100 or step % 1000 == 100
        report = dict(
            step=step,
            tokens=predicted,
            nll=round(nll / count, 4),
            seconds=round(time.perf_counter() - tic, 2),
        )
        if validate:
            scores = evaluate(model, valid, batch)
            report.update(
                valid=scores["all"]["nll"], logz_rmse=scores["all"]["logz_rmse"], sources=scores
            )
        print(report, flush=True)
        history.append(report)
        if done or step % 2000 == 100:
            temp = dest.with_suffix(".tmp")
            torch.save(
                dict(**info, steps=step, history=history, vocab=vocab, net=model.state_dict()), temp
            )
            temp.replace(dest)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("directory", type=Path)
    p.add_argument("dest", type=Path)
    p.add_argument("--initial", type=Path, help="Start a new pretraining stage from these weights")
    p.add_argument("--budget", type=int, default=200000000, help="Cumulative non-PAD targets")
    p.add_argument("--batch", type=int, default=96)
    p.add_argument("--width", type=int, default=64)
    p.add_argument("--dim", type=int, default=384)
    p.add_argument("--layers", type=int, default=5)
    p.add_argument("--expansion", type=int, default=3)
    p.add_argument("--seed", type=int, default=761)
    p.add_argument("--fast", action="store_true")
    p.add_argument(
        "--sampling", choices=("sentence", "reference", "tempered", "balanced"), default="sentence"
    )
    p.add_argument("--evaluate", action="store_true", help="Score the existing checkpoint at dest")
    args = vars(p.parse_args())
    if args.pop("evaluate"):
        scores = evaluate_checkpoint(args["directory"], args["dest"], args["width"], args["batch"])
        print(json.dumps(scores))
    else:
        train(**args)
