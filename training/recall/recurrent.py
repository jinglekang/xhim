"""Train the aligned key and character models in the same domain order."""
import json
import math

import numpy as np
import torch

from training.corpus.language_data import LANGUAGE, WIKI
from training.device import DEVICE
from training.paths import CHECKPOINTS, REPORTS


def samples(files, suffix, dtype, length, stride=1):
    parts = []
    for name in files:
        data = np.memmap(LANGUAGE / f"{name}.{suffix}", dtype=dtype, mode="r")
        parts.append(data.reshape(-1, length, 2)[::stride])
    return torch.from_numpy(np.concatenate(parts)).to(DEVICE)


def train(name, factory, loss, phases, seed, stride, length, warmup, floor, decay):
    torch.set_num_threads(3)
    keys = name == "keys"
    if not keys:
        torch.backends.cudnn.allow_tf32 = True

    def load(files, step=1):
        return samples(files, "keys" if keys else "bin", "u1" if keys else "<i2", length, step)

    pools = [load(WIKI, stride), load(["dialogue"]), load(["mdn"]), load(["talk"]), load(["extra"])]
    valid = load(["dev"])[:16384 if keys else 8192].long()
    report = dict(seed=seed, examples=[len(p) for p in pools], phases=[])
    state = None
    for steps, rate, sizes in phases:
        torch.manual_seed(seed)
        net = factory().to(DEVICE)
        adapt = state is not None
        if adapt:
            net.load_state_dict(state)
        opt = torch.optim.AdamW(net.parameters(), lr=rate, weight_decay=decay, fused=DEVICE == "cuda")
        history = []

        def evaluate(batch):
            with torch.autocast(device_type=DEVICE, dtype=torch.bfloat16, enabled=DEVICE == "cuda"):
                return loss(net, batch)

        for step in range(1, steps+1):
            batch = torch.cat([p[torch.randint(len(p), (size,), device=DEVICE)]
                               for p, size in zip(pools, sizes, strict=True)]).long()
            if adapt and not keys:
                # Hide some identifiers so the nearby Chinese still carries meaning.
                codes = batch[:, :, 0]
                unknown = (codes >= 704) & (torch.rand_like(codes, dtype=torch.float) < .45)
                codes.masked_fill_(unknown, 701)
            if step <= 5 or step % 100 == 0:
                cosine = .5 + .5*math.cos(step*math.pi/steps)
                opt.param_groups[0]["lr"] = rate * min(1., (step+warmup)/400) * (floor+(1.-floor)*cosine)
            opt.zero_grad(set_to_none=True)
            evaluate(batch).backward()
            opt.step()
            if step % 2000 == 0 or step == steps:
                net.eval()
                with torch.no_grad():
                    value = torch.stack([evaluate(v) for v in valid.split(1024 if keys else 384)]).mean()
                history.append(round(value.item(), 6))
                print(name, step, history[-1], flush=True)
                net.train()
        state = net.cpu().state_dict()
        report["phases"].append(dict(steps=steps, rate=rate, sizes=sizes, devLoss=history))

    target = CHECKPOINTS / f"{name}.pt"
    tmp = target.with_suffix(".tmp")
    torch.save(state, tmp)
    tmp.replace(target)
    REPORTS.mkdir(parents=True, exist_ok=True)
    (REPORTS / f"{name}-training.json").write_text(json.dumps(report, indent=2)+"\n", encoding="utf8")
