"""Quantize the desktop decoder weights from the FP32 training checkpoints."""
import json

import numpy as np
import torch
from safetensors.numpy import save_file

from collocations import phrase_counts
from paths import CHECKPOINTS, MODEL, deployment_size
from recall import deployment_lexicon
from topics import embeddings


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


def add_review(tensors, metadata):
    from safetensors import safe_open

    from train_review import alphabet

    with safe_open(CHECKPOINTS / "grams.safetensors", framework="numpy") as grams:
        metadata["english"] = grams.metadata()["english"]
        for name in grams.keys():
            tensors[name] = grams.get_tensor(name)
    state = torch.load(CHECKPOINTS / "review.pt", map_location="cpu", weights_only=True)
    chars, vocab = alphabet()
    if not np.array_equal(state["vocab"].numpy(), vocab):
        raise ValueError("Review pronunciation groups changed")
    metadata["characters"] = chars
    tensors["review.groups"] = vocab[:677, 1:61].astype("<u2")
    add_network(tensors, "review", state)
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
            raise ValueError(f"Invalid review tensor {key}")
        prefix = f"{name}.{key}"
        if array.ndim == 1:
            tensors[prefix] = array
        else:
            scale = np.maximum(np.abs(array).max(axis=1), 1e-6) / 127
            tensors[prefix+".scale"] = scale.astype("<f4")
            tensors[prefix+".weight"] = np.rint(array / scale[:, None]).astype("i1")


def add_topics(tensors, metadata, cn, counts):
    vocab, vectors = embeddings(cn, counts)
    metadata["topics"] = "".join(vocab)
    # Unit vectors share a fixed scale, including across different words.
    tensors["topic.weight"] = (vectors * 127).round().to(torch.int8).numpy()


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
        "format": "xhim-neural-5gram-v9",
        "homophones": json.dumps(labels, ensure_ascii=False, separators=(",", ":")),
        "quantization": "symmetric-int8-per-row",
        "vocab": json.dumps(vocab, ensure_ascii=False, separators=(",", ":")),
        "readings": json.dumps(readings, ensure_ascii=False, separators=(",", ":")),
        "logz": json.dumps(saved["logz"], allow_nan=False),
    }
    add_review(tensors, metadata)
    destination.parent.mkdir(parents=True, exist_ok=True)
    lexicon = deployment_lexicon()
    add_topics(tensors, metadata, json.loads(lexicon)["cn"], phrase_counts())
    lex = destination.with_name("lexicon.json")
    rank = destination.with_name("rank.json")
    tmp = destination.with_suffix(".tmp")
    lex_tmp = lex.with_suffix(".tmp")
    try:
        save_file(tensors, str(tmp), metadata=metadata)
        # A clean training run fits the ranker after the first export.
        size = deployment_size(tmp.stat().st_size, len(lexicon),
                               rank.stat().st_size if rank.exists() else 0)
        lex_tmp.write_bytes(lexicon)
        lex_tmp.replace(lex)
        tmp.replace(destination)
    finally:
        tmp.unlink(missing_ok=True)
        lex_tmp.unlink(missing_ok=True)
    print(f"Exported {destination} ({len(vocab)} tokens, {dim} dimensions)")
    print(f"Deployment: {size}")


if __name__ == "__main__":
    export(CHECKPOINTS / "lm.pt", CHECKPOINTS / "words.pt",
           CHECKPOINTS / "context.pt", MODEL / "lm.int8.safetensors")
