"""Quantize the desktop decoder weights from the FP32 training checkpoints."""
import json

import numpy as np
import torch
from safetensors.numpy import save_file

from paths import CHECKPOINTS, MODEL


def export(checkpoint, words_checkpoint, context_checkpoint, reverse_checkpoint, cloze_checkpoint, destination):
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
    reverse = torch.load(reverse_checkpoint, map_location="cpu", weights_only=True)
    right = reverse["state_dict"]
    if reverse["vocab"] != vocab or not torch.equal(right["offset"], state["offset"]):
        raise ValueError("Reverse model vocabulary or context mismatch")
    rows, reverse_dim = right["output.weight"].shape
    if rows != n or not 0 < reverse_dim <= 4096 or right["context.weight"].shape != (4*n, reverse_dim):
        raise ValueError("Invalid reverse model dimensions")
    # One table for four context positions followed by the predicted token.
    reverse_rows = torch.cat((right["context.weight"], right["output.weight"]))
    tensors["reverse.bias"] = right["output.bias"].numpy()
    if tensors["reverse.bias"].shape != (n,) or not np.isfinite(tensors["reverse.bias"]).all():
        raise ValueError("Invalid reverse model bias")
    words = torch.load(words_checkpoint, map_location="cpu", weights_only=True)
    readings = words["vocab"]
    if not readings or readings != sorted(set(readings)):
        raise ValueError("Invalid word vocabulary")
    weights = words["weight"]
    context = torch.load(context_checkpoint, map_location="cpu", weights_only=True)
    labels = context["labels"]
    if not labels or labels != sorted(set(labels)) or context["vocab"] != vocab:
        raise ValueError("Invalid homophone vocabulary")
    cloze = torch.load(cloze_checkpoint, map_location="cpu", weights_only=True)
    if cloze["vocab"] != vocab:
        raise ValueError("Cloze vocabulary mismatch")
    embed = cloze["embedding"].shape[1]
    hidden = cloze["input"]["weight"].shape[0]
    for name, size in [("input", hidden), ("hidden", hidden), ("output", n)]:
        bias = cloze[name]["bias"].numpy()
        if bias.shape != (size,) or not np.isfinite(bias).all():
            raise ValueError(f"Invalid cloze {name} bias")
        tensors[f"cloze.{name}.bias"] = bias
    for name, tensor, rows, width in [
        ("cloze.embedding", cloze["embedding"], n, embed),
        ("cloze.input", cloze["input"]["weight"], hidden, 8*embed),
        ("cloze.hidden", cloze["hidden"]["weight"], hidden, hidden),
        ("cloze.output", cloze["output"]["weight"], n, hidden),
        ("homophone", context["weight"], len(labels), dim),
        ("context", state["context.weight"], 4*n, dim),
        ("output", state["output.weight"], n, dim),
        ("reverse", reverse_rows, 5*n, reverse_dim),
        ("word", weights, 4*len(readings), weights.shape[1]),
    ]:
        matrix = tensor.numpy()
        if not width or matrix.shape != (rows, width) or not np.isfinite(matrix).all():
            raise ValueError(f"Invalid {name} weights")
        scale = np.maximum(np.abs(matrix).max(axis=1), 1e-6) / 127
        tensors[name+".scale"] = scale.astype("<f4")
        tensors[name+".weight"] = np.rint(matrix / scale[:, None]).astype("i1")
    metadata = {
        "format": "xhim-neural-5gram-v5",
        "homophones": json.dumps(labels, ensure_ascii=False, separators=(",", ":")),
        "quantization": "symmetric-int8-per-row",
        "vocab": json.dumps(vocab, ensure_ascii=False, separators=(",", ":")),
        "readings": json.dumps(readings, ensure_ascii=False, separators=(",", ":")),
        "logz": json.dumps(saved["logz"], allow_nan=False),
    }
    destination.parent.mkdir(parents=True, exist_ok=True)
    tmp = destination.with_suffix(".tmp")
    save_file(tensors, str(tmp), metadata=metadata)
    tmp.replace(destination)
    print(f"Exported {destination} ({n} tokens, {dim} dimensions)")


if __name__ == "__main__":
    export(CHECKPOINTS / "lm.pt", CHECKPOINTS / "words.pt",
           CHECKPOINTS / "context.pt", CHECKPOINTS / "reverse.pt",
           CHECKPOINTS / "cloze.pt", MODEL / "lm.int8.safetensors")
