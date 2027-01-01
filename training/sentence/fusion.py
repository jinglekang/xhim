"""Learn relative costs within retrieved groups. Reserve SHA prefixes 0..25 for reporting."""

import argparse
import json
from pathlib import Path

import numpy as np
import torch
from torch.nn import functional as F

BUCKETS = ("equal", "unequal", "latin", "missing", "unique")
L2 = 0.0005


def read_groups(lines):
    for i, line in enumerate(lines, 1):
        prefix, bucket, rank, candidates = json.loads(line)
        rows = np.asarray(candidates, dtype=np.float64)
        if (
            type(prefix) is not int
            or not 0 <= prefix < 52
            or bucket not in BUCKETS
            or type(rank) is not int
            or not 0 <= rank <= len(candidates)
            or (len(candidates) and rows.shape != (len(candidates), 4))
            or not np.isfinite(rows).all()
        ):
            raise ValueError(f"Invalid candidate group at line {i}")
        yield prefix, bucket, rank, rows


def fit(groups):
    # An unreachable target contributes no supervision. Do not inject it into the list.
    train = [
        (rows, rank - 1)
        for prefix, _, rank, rows in groups
        if prefix >= 26 and rank and len(rows) > 1
    ]
    if not train:
        raise ValueError("No reachable training groups with competing candidates")
    lengths = np.array([len(rows) for rows, _ in train])
    valid = np.arange(lengths.max()) < lengths[:, None]
    x = np.zeros((*valid.shape, 4), dtype=np.float64)
    x[valid] = np.concatenate([rows for rows, _ in train])
    # Group offsets cancel in softmax. Scale features using only within-group
    # variation from the training partition, then return raw-cost coefficients.
    x -= x.sum(axis=1, keepdims=True) / lengths[:, None, None]
    x[~valid] = 0
    scale = np.sqrt(np.square(x).sum(axis=(0, 1)) / lengths.sum())
    scale[scale == 0] = 1
    features = torch.from_numpy(x / scale)
    mask = torch.from_numpy(~valid)
    target = torch.tensor([index for _, index in train], dtype=torch.long, device="cpu")

    def solve(n):
        beta = torch.zeros(n, dtype=torch.float64, device="cpu", requires_grad=True)
        opt = torch.optim.LBFGS([beta], max_iter=60, line_search_fn="strong_wolfe")

        def objective():
            opt.zero_grad()
            logits = -(features[:, :, :n] @ beta)
            value = F.cross_entropy(logits.masked_fill(mask, -torch.inf), target)
            value = value + L2 * beta.square().sum()
            value.backward()
            return value

        opt.step(objective)
        weights = np.zeros(4)
        weights[:n] = beta.detach().numpy() / scale[:n]
        if not np.isfinite(weights).all():
            raise ValueError("Non-finite fusion weights")
        return weights.tolist()

    return len(train), {
        "retrieval": [1.0, 0.0, 0.0, 0.0],
        "language": [0.0, 1.0, 0.65, 0.0],
        "without_count": solve(3),
        "fusion": solve(4),
    }


def diagnose(groups, weights):
    # Missing targets are misses for all methods, including the reachability denominator.
    costs = np.array(list(weights.values())).T
    rows = []
    for prefix, bucket, rank, candidates in groups:
        if prefix >= 26:
            continue
        hits = (
            np.argmin(candidates @ costs, axis=0) == rank - 1
            if rank
            else np.zeros(len(weights), dtype=bool)
        )
        rows.append((bucket, rank > 0, hits))
    if not rows:
        raise ValueError("No diagnostic groups in SHA prefixes 0..25")
    names = np.array([name for name, _, _ in rows])
    reachable = np.array([found for _, found, _ in rows])
    hits = np.stack([row for _, _, row in rows])
    result = {}
    for name in ("all", *BUCKETS):
        selected = names == name if name != "all" else np.ones(len(names), dtype=bool)
        size, found = int(selected.sum()), int(reachable[selected].sum())
        stats = dict(samples=size, reachable=found, reach_rate=found / size if size else None)
        winners = hits[selected].T
        baseline = winners[list(weights).index("retrieval")]
        for method, win in zip(weights, winners, strict=True):
            correct = int(win.sum())
            gain, loss = int((win & ~baseline).sum()), int((~win & baseline).sum())
            stats[method] = dict(
                top1=correct,
                rate=correct / size if size else None,
                gain=gain,
                loss=loss,
                net=gain - loss,
            )
        result[name] = stats
    return result


def run(lines):
    groups = list(read_groups(lines))
    count, weights = fit(groups)
    return dict(fit_groups=count, weights=weights, diagnostics=diagnose(groups, weights))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("input", type=Path)
    cli.add_argument("output", type=Path)
    args = cli.parse_args()
    if args.input.resolve() == args.output.resolve():
        cli.error("Use different input and output paths")
    torch.set_num_threads(1)
    with args.input.open(encoding="utf8") as lines:
        report = run(lines)
    payload = json.dumps(report["weights"]["fusion"], allow_nan=False)
    args.output.write_text(payload + "\n", encoding="utf8")
    print(json.dumps(report, allow_nan=False))


if __name__ == "__main__":
    main()
