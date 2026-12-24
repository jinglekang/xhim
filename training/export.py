"""Export a self-contained FP32 training checkpoint for the desktop decoder."""
import json

import numpy as np
import torch
from safetensors.numpy import save_file

from paths import CHECKPOINTS, MODEL


def export(checkpoint, destination):
    saved = torch.load(checkpoint, map_location="cpu", weights_only=True)
    vocab, state = saved["vocab"], saved["state_dict"]
    n, dim = state["output.weight"].shape
    if len(vocab) != n or len(set(vocab)) != n or vocab[:4] != ["<s>", "<unk>", "<en>", "<num>"]:
        raise ValueError("Vocabulary does not match the language model")
    if not torch.equal(state["offset"], torch.arange(4) * n):
        raise ValueError("Expected four position-specific embeddings")
    tensors = {"output.bias": state["output.bias"].numpy()}
    if tensors["output.bias"].shape != (n,) or not np.isfinite(tensors["output.bias"]).all():
        raise ValueError("Invalid output bias")
    for name, rows in [("context", 4*n), ("output", n)]:
        matrix = state[name+".weight"].numpy()
        if matrix.shape != (rows, dim) or not np.isfinite(matrix).all():
            raise ValueError(f"Invalid {name} weights")
        scale = np.maximum(np.abs(matrix).max(axis=1), 1e-6) / 127
        tensors[name+".scale"] = scale.astype("<f4")
        tensors[name+".weight"] = np.rint(matrix / scale[:, None]).astype("i1")
    metadata = {
        "format": "xhim-neural-5gram-v1",
        "quantization": "symmetric-int8-per-row",
        "vocab": json.dumps(vocab, ensure_ascii=False, separators=(",", ":")),
        "logz": json.dumps(saved["logz"], allow_nan=False),
    }
    destination.parent.mkdir(parents=True, exist_ok=True)
    tmp = destination.with_suffix(".tmp")
    save_file(tensors, str(tmp), metadata=metadata)
    tmp.replace(destination)
    print(f"Exported {destination} ({n} tokens, {dim} dimensions)")


if __name__ == "__main__":
    export(CHECKPOINTS / "lm.pt", MODEL / "lm.int8.safetensors")
