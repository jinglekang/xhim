"""Quantize the desktop decoder weights from the FP32 training checkpoints."""
import argparse
import json
import subprocess
from pathlib import Path

import numpy as np
import torch
from safetensors.numpy import save_file

from training.deployment.index import deployment_lexicon
from training.paths import CHECKPOINTS, MODEL, RETRIEVAL_LEXICON, ROOT, deployment_size


def deployment_rows(vocab, readings, adapted, support):
    adapted = set(adapted)
    if not adapted.issubset(vocab):
        raise ValueError("Adapted terms missing from vocabulary")
    # The short-context models use the frequency-ordered head. All syllable
    # groups (including rare characters) remain in the sequence models.
    han = [i for i, word in enumerate(vocab[4:], 4) if not word.isascii()]
    english = [i for i, word in enumerate(vocab[4:], 4) if word.isascii()]
    tokens = [0, 1, 2, 3] + han[:3200]
    tokens.extend(i for rank, i in enumerate(english)
                  if rank < 384 or len(vocab[i]) <= 2 or vocab[i] in adapted)
    kept = {vocab[i] for i in tokens}
    # The short-context LM and the word scorer have independent vocabularies.
    # Keep a reading supported by a frequent word even if its character
    # would map to <unk> in the sentence model.
    pronunciations = [i for i, (reading, freq) in enumerate(zip(readings, support, strict=True))
                      if reading[2:] in kept or freq >= 5000]
    return tokens, pronunciations


def select_rows(array, size, ids):
    # Position-specific embedding blocks share one ID mapping.
    width = array.shape[1]
    return array.reshape(-1, size, width)[:, ids].reshape(-1, width)


def add_retrieval(tensors, metadata):
    from safetensors import safe_open

    from training.recall.phonetic import alphabet

    with safe_open(CHECKPOINTS / "grams.safetensors", framework="numpy") as grams:
        metadata["english"] = grams.metadata()["english"]
        for name in grams.keys():
            tensors[name] = grams.get_tensor(name)
    chars, vocab = alphabet()
    metadata["characters"] = chars
    tensors["review.groups"] = vocab[:677, 1:61].astype("<u2")
    phonetic = torch.load(CHECKPOINTS / "phonetic.pt", map_location="cpu", weights_only=True)
    if not np.array_equal(phonetic["vocab"].numpy(), vocab):
        raise ValueError("Phonetic pronunciation groups changed")
    add_network(tensors, "phonetic", phonetic)
    add_network(tensors, "keys", torch.load(CHECKPOINTS / "keys.pt", map_location="cpu", weights_only=True))


def add_network(tensors, name, state):
    for key, value in state.items():
        if key == "vocab":
            continue
        array = value.numpy()
        if not np.isfinite(array).all():
            raise ValueError(f"Invalid retrieval tensor {key}")
        prefix = f"{name}.{key}"
        if array.ndim == 1:
            tensors[prefix] = array
        else:
            scale = np.maximum(np.abs(array).max(axis=1), 1e-6) / 127
            tensors[prefix+".scale"] = scale.astype("<f4")
            tensors[prefix+".weight"] = np.rint(array / scale[:, None]).astype("i1")


def export(checkpoint, words_checkpoint, context_checkpoint, destination):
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
    words = torch.load(words_checkpoint, map_location="cpu", weights_only=True)
    readings = words["vocab"]
    if not readings or readings != sorted(set(readings)):
        raise ValueError("Invalid word vocabulary")
    weights = words["weight"]
    context = torch.load(context_checkpoint, map_location="cpu", weights_only=True)
    labels = context["labels"]
    if not labels or labels != sorted(set(labels)) or context["vocab"] != vocab:
        raise ValueError("Invalid homophone vocabulary")
    tokens, pronunciations = deployment_rows(vocab, readings, saved["adapted"], words["support"])
    tensors["output.bias"] = tensors["output.bias"][tokens]
    for name, tensor, rows, width in [
        ("homophone", context["weight"], len(labels), dim),
        ("context", state["context.weight"], 4*n, dim),
        ("output", state["output.weight"], n, dim),
        ("word", weights, 4*len(readings), weights.shape[1]),
    ]:
        matrix = tensor.numpy()
        if not width or matrix.shape != (rows, width) or not np.isfinite(matrix).all():
            raise ValueError(f"Invalid {name} weights")
        if name in ("context", "output"):
            matrix = select_rows(matrix, n, tokens)
        elif name == "word":
            matrix = select_rows(matrix, len(readings), pronunciations)
        scale = np.maximum(np.abs(matrix).max(axis=1), 1e-6) / 127
        tensors[name+".scale"] = scale.astype("<f4")
        tensors[name+".weight"] = np.rint(matrix / scale[:, None]).astype("i1")
    vocab = [vocab[i] for i in tokens]
    readings = [readings[i] for i in pronunciations]
    metadata = {
        "format": "xhim-neural-5gram-v10",
        "homophones": json.dumps(labels, ensure_ascii=False, separators=(",", ":")),
        "quantization": "symmetric-int8-per-row",
        "vocab": json.dumps(vocab, ensure_ascii=False, separators=(",", ":")),
        "readings": json.dumps(readings, ensure_ascii=False, separators=(",", ":")),
        "logz": json.dumps(saved["logz"], allow_nan=False),
    }
    add_retrieval(tensors, metadata)
    destination.parent.mkdir(parents=True, exist_ok=True)
    lex = destination.with_name("lexicon.bin")
    source_tmp = RETRIEVAL_LEXICON.with_suffix(".tmp")
    rank = destination.with_name("rank.json")
    tmp = destination.with_suffix(".tmp")
    lex_tmp = lex.with_suffix(".tmp")
    try:
        save_file(tensors, str(tmp), metadata=metadata)
        source_tmp.write_bytes(deployment_lexicon())
        subprocess.run(["cargo", "xhim", "compile-lexicon", source_tmp, lex_tmp.resolve()],
                       cwd=ROOT, check=True)
        # A clean training run fits the ranker after the first export.
        size = deployment_size(tmp.stat().st_size, lex_tmp.stat().st_size,
                               rank.stat().st_size if rank.exists() else 0)
        source_tmp.replace(RETRIEVAL_LEXICON)
        lex_tmp.replace(lex)
        tmp.replace(destination)
    finally:
        tmp.unlink(missing_ok=True)
        lex_tmp.unlink(missing_ok=True)
        source_tmp.unlink(missing_ok=True)
    print(f"Exported {destination} ({len(vocab)} tokens, {dim} dimensions)")
    print(f"Deployment: {size}")


def deploy(destination, transformer, coefficients):
    """Attach the exact INT8 checkpoint and its global coefficients in one replace."""
    from safetensors import safe_open

    weights = np.asarray(json.loads(coefficients.read_bytes()), dtype=np.float64)
    if (weights.shape != (4,) or not np.isfinite(weights).all()
            or min(weights[:2]) <= 0 or weights[2] < 0):
        raise ValueError("Expected four finite sentence coefficients")
    with safe_open(transformer, framework="numpy") as model:
        meta = (model.metadata() or {}).get("transformer")
        if not meta:
            raise ValueError("Missing Transformer metadata")
        tensors = {name: model.get_tensor(name) for name in model.keys()}
    if ("transformer.embedding.weight" not in tensors
            or any(not name.startswith("transformer.") for name in tensors)
            or tensors["transformer.embedding.weight"].dtype != np.int8
            or any(t.ndim == 2 and k != "transformer.position" and t.dtype != np.int8
                   for k, t in tensors.items())):
        raise ValueError("Expected an INT8 sentence model")
    with safe_open(destination, framework="numpy") as model:
        metadata = model.metadata() or {}
        if "format" not in metadata:
            raise ValueError("Missing retrieval model")
        for name in model.keys():
            if not name.startswith("transformer."):
                tensors[name] = model.get_tensor(name)
    metadata.update(transformer=meta, fusion=json.dumps(weights.tolist(), allow_nan=False))
    tmp = destination.with_suffix(".tmp")
    try:
        save_file(tensors, str(tmp), metadata=metadata)
        tmp.replace(destination)
    finally:
        tmp.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sentence", nargs=2, type=Path, metavar=("INT8", "FUSION"),
                        help="Attach a trained Transformer to the exported retrieval model")
    args = parser.parse_args()
    destination = MODEL / "lm.int8.safetensors"
    if args.sentence:
        deploy(destination, *args.sentence)
        print(deployment_size(destination.stat().st_size, (MODEL / "lexicon.bin").stat().st_size,
                              (MODEL / "rank.json").stat().st_size))
    else:
        export(CHECKPOINTS / "lm.pt", CHECKPOINTS / "words.pt",
               CHECKPOINTS / "context.pt", destination)
