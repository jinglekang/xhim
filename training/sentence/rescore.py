"""Prepare a causal candidate scorer for INT8 decoding and offline evaluation."""
import argparse
import json
import re
import numpy as np
import torch
from safetensors.numpy import save_file

from training.sentence.sequence_data import BOS, END, PAUSE, LENGTH, encode
from training.sentence.transformer import LOG_Z, Transformer


def load(checkpoint, quantize=False):
    saved = torch.load(checkpoint, map_location="cpu", weights_only=True)
    info = {k: saved[k] for k in ("width", "layers", "vocab")}
    info.update(log_z=LOG_Z, length=LENGTH)
    expand = saved["net"]["blocks.0.expand.weight"].shape[0]
    net = Transformer(len(info["vocab"]), info["width"], info["layers"], expand // info["width"])
    net.load_state_dict(saved["net"])
    tensors = {}
    for key, t in net.state_dict().items():
        value = t.numpy()
        if not np.isfinite(value).all():
            raise ValueError(key)
        name = f"transformer.{key}"
        if value.ndim == 2 and key != "position" and quantize:
            scale = np.maximum(np.abs(value).max(axis=1), 1e-6) / 127
            tensors[name + ".scale"] = scale
            tensors[name] = np.round(value/scale[:, None]).astype(np.int8)
            value[:] = tensors[name] * scale[:, None]
        else:
            tensors[name] = value
    return net.eval(), info, tensors


def export(checkpoint, dest):
    _, info, tensors = load(checkpoint, True)
    save_file(tensors, dest, metadata={"transformer": json.dumps(info, ensure_ascii=False)})


def sequence(ids, text, ctx):
    # The origin is always known. A pause replaces the last punctuation.
    body = encode(text, ids)[-(LENGTH-1):]
    ctx = ctx.rstrip(" \t")
    pause = ctx.endswith((",", "，", "；", ";", "：", ":"))
    last = re.split(r"[^一-鿿A-Za-z0-9 \t]", ctx[:-1] if pause else ctx)[-1]
    history = encode(last, ids)[-12:]
    if history and pause:
        history.append(PAUSE)
    space = LENGTH-1-len(body)
    prefix = [BOS] + (history[-space:] if space else [])
    return prefix + body, len(prefix)-1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkpoint")
    parser.add_argument("output")
    args = parser.parse_args()
    export(args.checkpoint, args.output)
