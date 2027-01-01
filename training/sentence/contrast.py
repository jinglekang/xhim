"""Contrastive adaptation on same-spelling hypotheses mined by the Rust decoder."""

import argparse
import hashlib
import json
import math
import time
from pathlib import Path

import numpy as np
import torch
from torch.nn import functional as F

from training.device import DEVICE
from training.sentence.competition import GROUPS
from training.sentence.rescore import load, sequence
from training.sentence.sequence_data import END, LENGTH, PAD, PAUSE, UNKNOWN
from training.sentence.transformer import LOG_Z


def competitors(ids, target, context, rows, width, pool_size):
    """Keep competitors in retrieval order, without injecting missing targets."""
    rows = rows[:pool_size]
    reference = next((cost for text, cost, *_ in rows if text == target), None)
    if reference is None:
        return []
    gold, start = sequence(ids, target, context)
    body = gold[start + 1 :]
    if not body or UNKNOWN in body:
        return []
    selected = [(gold, start, reference)]
    # Different spellings can share a token sequence but have distinct retrieval costs.
    seen = {target}
    for text, cost, *_ in rows:
        tokens, offset = sequence(ids, text, context)
        reply = tokens[offset + 1 :]
        if not reply or UNKNOWN in reply or text in seen:
            continue
        seen.add(text)
        selected.append((tokens, offset, cost))
        if len(selected) == width:
            break
    return selected


def pack(groups, ids, width=4, pool_size=24):
    if not 2 <= width <= pool_size <= 32:
        raise ValueError("Expected 2 <= candidates <= pool size <= 32")
    examples, seen = [], set()

    for group in groups:
        with group.open(encoding="utf8") as lines:
            for keys, context, target, rows in map(json.loads, lines):
                key = keys, context, target
                # The first 52 buckets are exclusively for fitting and evaluation.
                if key in seen or hashlib.sha256(target.encode("utf8")).digest()[0] < 52:
                    continue
                seen.add(key)
                options = competitors(ids, target, context, rows, width, pool_size)
                if len(options) > 1:
                    examples.append(options)
    data = np.full((len(examples), width, LENGTH), PAD, np.int16)
    starts = np.zeros((len(examples), width), np.int16)
    costs = np.zeros((len(examples), width), np.float32)
    for i, candidates in enumerate(examples):
        for j, (tokens, offset, cost) in enumerate(candidates):
            # Constant per-query offsets cancel. Center before converting to float32.
            costs[i, j] = cost - candidates[0][2]
            data[i, j, : len(tokens)] = tokens
            starts[i, j] = offset
    if not np.isfinite(costs).all():
        raise ValueError("Non-finite retrieval costs")
    return torch.from_numpy(data), torch.from_numpy(starts), torch.from_numpy(costs)


def objective(net, batch, offsets, prior, *, totals=None):
    n, width, length = batch.shape
    rows = batch.flatten(0, 1)
    lens = rows.ne(PAD).sum(1)
    valid = lens > 0
    last = (lens - 1).clamp_min(0)
    steps = torch.arange(length, device=batch.device)
    content = (steps >= offsets.reshape(-1, 1)) & (steps < last[:, None])
    hidden = net.norm(net.blocks(net.embedding(rows) + net.position[:length]))
    # Compute only the conditional logits that will be read by the native scorer.
    follow = rows.roll(-1, dims=1)
    scores = (hidden * net.embedding(follow)).sum(-1) + net.bias[follow] - LOG_Z
    stopped = hidden[torch.arange(n * width, device=batch.device), last]
    bounds = F.linear(
        stopped, net.embedding.weight[END : PAUSE + 1], net.bias[END : PAUSE + 1]
    ).float()
    ends = torch.logsumexp(bounds, dim=1) - LOG_Z
    body = (scores * content).sum(1)
    # The four features match native inference. The retrieval scale stays fixed.
    costs, scales = prior
    total = (
        -0.5 * costs.flatten()
        + scales[0] * body
        + scales[1] * ends
        - scales[2] * content.sum(1)
    )
    logits = total.masked_fill(~valid, -1e4).view(n, width)
    mmi = -F.log_softmax(logits, -1)[:, 0].mean()
    # Train the normalizer on every prefix the scorer uses. Penalizing gold
    # prefixes alone would allow negative paths to drift off the common scale.
    stop = (steps == last[:, None]) & valid[:, None]
    reached = content | stop
    lm = F.linear(hidden[reached], net.embedding.weight, net.bias).float()
    normalizer = torch.logsumexp(lm, -1) - LOG_Z
    gold = torch.zeros_like(content)
    gold[::width] = content[::width]
    nll = normalizer[gold[reached]] - scores[gold]
    if totals is None:
        totals = n, nll.numel(), normalizer.numel()
    loss = (
        mmi * (n / totals[0])
        + 0.30 * (nll.sum() / totals[1])
        + 0.12 * (normalizer.square().sum() / totals[2])
    )
    wins = (logits[:, 0] > logits[:, 1:].amax(1)).float().mean()
    return loss, mmi.detach(), wins


def accumulate(net, rows, offsets, prior, microbatch):
    """Backpropagate one logical batch without splitting competition lists."""
    if microbatch < 1:
        raise ValueError("Microbatch must be positive")
    totals = None
    if microbatch < len(rows):
        # The three means count lists, gold tokens, and all scored positions
        # (one extra end position per non-empty path). Padding contributes zero.
        spans = rows.ne(PAD).sum(-1) - offsets
        totals = len(rows), (spans[:, 0] - 1).sum(), spans.sum()
    for start in range(0, len(rows), microbatch):
        part = slice(start, start + microbatch)
        local = (prior[0][part], prior[1])
        with torch.autocast(device_type="cuda", dtype=torch.bfloat16, enabled=rows.is_cuda):
            loss, _, _ = objective(net, rows[part], offsets[part], local, totals=totals)
        loss.backward()


def adapt(
    groups, steps, batch, seed, *, checkpoint, output=None,
    candidates=8, pool_size=24, microbatch=None, save_steps=(),
):
    if steps < 1 or batch < 1:
        raise ValueError("Steps and batch size must be positive")
    if microbatch is None:
        microbatch = batch
    if not 1 <= microbatch <= batch:
        raise ValueError("Microbatch must be between 1 and the logical batch size")
    torch.set_num_threads(4)
    torch.manual_seed(seed)
    source = checkpoint
    dest = output or source.with_stem(source.stem + "-mmi")
    if any(not 0 < step < steps for step in save_steps):
        raise ValueError("Snapshots must be between the first and penultimate updates")
    checkpoints = {step: dest.with_stem(f"{dest.stem}-step{step}") for step in save_steps}
    checkpoints[steps] = dest
    if any(source.resolve() == path.resolve() for path in checkpoints.values()):
        raise ValueError("Use a separate output checkpoint")
    net, meta, _ = load(source)
    meta["expansion"] = net.blocks[0].expand.out_features // meta["width"]
    ids = {s: i for i, s in enumerate(meta["vocab"])}
    examples, offsets, costs = pack(groups, ids, candidates, pool_size)
    if len(examples) < batch * 2:
        raise ValueError("Not enough distinct competitors")
    # Initializing the checkpoint's embedding consumes a vocabulary-dependent
    # number of random draws. Split and sample with independent generators.
    perm = torch.randperm(len(examples), generator=torch.Generator().manual_seed(seed))
    sampler = torch.Generator(device=DEVICE).manual_seed(seed)
    count = len(examples) - max(batch, len(examples) // 20)
    print(f"{count} training groups, {len(examples) - count} held aside for diagnostics")
    groups = (examples, offsets, costs)
    data, starts, costs = (t[perm].to(DEVICE) for t in groups)
    net.to(DEVICE).train()
    opt = torch.optim.AdamW(
        net.parameters(), lr=0.00005, weight_decay=0.04, betas=(0.9, 0.98), fused=DEVICE == "cuda"
    )

    scales = torch.nn.Parameter(torch.tensor([0.5, 0.5, 0.0], device=DEVICE))
    opt.add_param_group({"params": [scales], "weight_decay": 0.0})

    def compare(idx):
        rows = data[idx].long()
        with torch.autocast(device_type=DEVICE, dtype=torch.bfloat16, enabled=DEVICE == "cuda"):
            return objective(net, rows, starts[idx], (costs[idx], scales))

    dest.parent.mkdir(parents=True, exist_ok=True)
    begin = time.perf_counter()
    report = []
    for step in range(steps + 1):
        if step:
            opt.param_groups[0]["lr"] = (
                0.000065
                * (256 / meta["width"]) ** 0.5
                * min(1.0, step / 100)
                * (0.58 + 0.42 * math.cos(math.pi * step / steps))
            )
            opt.param_groups[1]["lr"] = 10 * opt.param_groups[0]["lr"]
            opt.zero_grad(set_to_none=True)
            idx = torch.randint(count, (batch,), device=DEVICE, generator=sampler)
            prior = (costs[idx], scales)
            accumulate(net, data[idx].long(), starts[idx], prior, microbatch)
            torch.nn.utils.clip_grad_norm_(net.parameters(), 1.0)
            opt.step()
        if step % 500 == 0 or step in checkpoints:
            with torch.no_grad():
                holdout = torch.arange(count, len(examples), device=DEVICE)
                metrics = sum(
                    torch.stack(compare(idx)) * len(idx) for idx in holdout.split(384 // candidates)
                ) / len(holdout)
            if not metrics.isfinite().all():
                raise ValueError(f"Non-finite loss at {step}")
            entry = dict(
                step=step,
                mmi=round(metrics[1].item(), 5),
                top1=round(metrics[2].item(), 5),
                seconds=round(time.perf_counter() - begin, 1),
            )
            entry["weights"] = [0.5, *scales.detach().tolist()]
            print(entry, flush=True)
            report.append(entry)
            if step in checkpoints:
                path = checkpoints[step]
                tmp = path.with_name(path.name + ".tmp")
                try:
                    torch.save(
                        dict(
                            **meta,
                            net=net.state_dict(),
                            history=report,
                            seed=seed,
                            batch=batch,
                            microbatch=microbatch,
                            steps=step,
                            candidates=candidates,
                            pool_size=pool_size,
                            schedule_steps=steps,
                        ),
                        tmp,
                    )
                    tmp.replace(path)
                finally:
                    tmp.unlink(missing_ok=True)
    print(f"Saved {dest}", flush=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--groups", type=Path, nargs="+", default=[GROUPS])
    cli.add_argument("--checkpoint", type=Path, required=True, help="Pretrained Transformer checkpoint")
    cli.add_argument(
        "--output", type=Path, help="Output checkpoint, with parent directories created"
    )
    cli.add_argument(
        "--save-steps", type=int, nargs="+", default=(),
        help="Save intermediate checkpoints without changing the learning-rate schedule",
    )
    cli.add_argument("--candidates", type=int, default=8, help="Rank this many paths including gold")
    cli.add_argument("--pool-size", type=int, default=24, help="Retrieval cutoff")
    cli.add_argument("--steps", type=int, default=3500)
    cli.add_argument("--batch", type=int, default=32, help="Competition lists per optimizer step")
    cli.add_argument("--microbatch", type=int, help="Maximum lists per backward pass")
    cli.add_argument("--seed", type=int, default=165)
    adapt(**vars(cli.parse_args()))
