"""Compact character n-grams into ordered continuation lists for the decoder."""
import json

import numpy as np
from safetensors.numpy import save_file

from training.corpus.language_data import LANGUAGE
from training.paths import CHECKPOINTS

DOMAINS = ("wiki", "talk", "mdn")
ROW = np.dtype([("key", "<u8"), ("count", "<u4")])
BLOCK = 16
# Exact continuation counts for common contexts. Preserve even one-off
# character pairs in the smaller conversational and technical corpora.
EXACT = {"wiki": (16, 90, 420), "talk": (1, 5, 10), "mdn": (1, 2, 4)}
# Store much rarer but informative associations separately from the trie.
# Minimum association score and Bloom filter size (MiB).
ASSOCIATIONS = {3: (1.2, 3), 4: (3.5, 2)}


def offsets(lengths):
    """Absolute offset per block, one byte per row. Spill long blocks into a side table."""
    starts = np.zeros((len(lengths) // BLOCK + 1) * BLOCK, dtype=np.uint32)
    np.cumsum(lengths, out=starts[1:len(lengths)+1], dtype=np.uint32)
    starts[len(lengths)+1:] = starts[len(lengths)]
    blocks = starts.reshape(-1, BLOCK)
    delta = blocks - blocks[:, :1]
    large = delta[:, -1] >= 256
    base = blocks[:, 0].copy()
    base[large] = np.arange(large.sum(), dtype=np.uint32) | 0x80000000
    return {"base": base, "delta": delta.astype(np.uint8).reshape(-1), "spill": blocks[large]}


def mark(table, keys):
    """Four probes via double hashing. Must match the decoder's contains()."""
    x = (keys ^ (keys >> 30)) * np.uint64(0xbf58476d1ce4e5b9)
    x = (x ^ (x >> 27)) * np.uint64(0x94d049bb133111eb)
    x ^= x >> 31
    lo = x.astype(np.uint32)
    step = (x >> 32).astype(np.uint32) | 1
    for i in range(4):
        slots = ((lo + i*step).astype(np.uint64) * np.uint64(table.size*8)) >> 32
        np.bitwise_or.at(table, slots >> 3, np.uint8(1) << (slots.astype(np.uint8) & 7))


def lookup_counts(rows, keys):
    if not len(rows):
        return np.zeros(len(keys), dtype=np.uint32)
    ids = np.searchsorted(rows["key"], keys).clip(max=len(rows)-1)
    return np.where(rows["key"][ids] == keys, rows["count"][ids], 0)


def associations(levels, roots, n, triples=None):
    """Select repeated windows that add evidence beyond their shorter contexts.

    For ABC the conditional independence estimate is count(AB)*count(BC)/count(B).
    For ABCD the shared context is BC. Work in blocks to bound temporary RAM.
    """
    threshold, _ = ASSOCIATIONS[n]
    selected = []

    def lookup(order, keys):
        return lookup_counts(levels[order-2], keys).astype(np.float64)

    rows = levels[n-2]
    for start in range(0, len(rows), 2_000_000):
        block = rows[start:start+2_000_000]
        k, count = block["key"], block["count"]
        use = (count >= 2) & (count < EXACT["wiki"][n-2])
        if n == 4:
            # Sentence markers do not represent internal four-token phrases.
            use &= ((k & 65535) >= 32) & ((k >> 48) >= 32)
        k = k[use]
        left, right = k >> 16, k & ((1 << (16*(n-1)))-1)
        a, b = lookup(n-1, left), lookup(n-1, right)
        middle = roots[right >> 16] if n == 3 else lookup(2, right >> 16)
        c = count[use].astype(np.float64)
        # Lift alone favors chance matches between rare tokens. Require
        # repeated support and a reliable continuation in either direction.
        gain = c * middle / np.maximum(a*b, 1.)
        context = np.minimum(a, b)
        use = (gain >= 1.5) & (context >= (EXACT["wiki"][0] if n == 3 else 1))
        c = c[use]
        score = c * np.log(np.minimum(gain[use], 5000)) / np.sqrt(context[use])
        keys = k[use][score >= threshold]
        if n == 4:
            # The decoder only consults a quad when it knows a neighboring
            # triple. Do not spend capacity on unreachable associations.
            keys = keys[linked(keys, triples)]
        selected.append(keys)
    return np.concatenate(selected) if selected else np.empty(0, dtype=np.uint64)


def linked(keys, triples):
    def known(side):
        if not len(triples):
            return np.zeros(len(side), dtype=bool)
        index = np.searchsorted(triples, side).clip(max=len(triples)-1)
        return triples[index] == side
    return known(keys >> 16) | known(keys & ((1 << 48)-1))


def conversation_phrases(triples, quads):
    """Keep tightly bound expressions even when the whole phrase is rare."""
    k = quads["key"]
    left = triples["count"][np.searchsorted(triples["key"], k >> 16)]
    right = triples["count"][np.searchsorted(triples["key"], k&0xffffffffffff)]
    # Require both stored contexts and a geometric mean conditional
    # probability of at least 1/3 in the two directions.
    linked = np.minimum(left, right) >= EXACT["talk"][1]
    return linked & (9 * quads["count"].astype(np.float64)**2 >= left.astype(np.float64)*right)


def domain(path, name):
    rows = np.memmap(path, dtype=ROW, mode="r")
    ends = np.searchsorted(rows["key"], np.array([1 << k for k in (16, 32, 48)], dtype=np.uint64))
    uni, *levels = np.split(rows, ends)
    roots = np.zeros(65536, dtype=np.uint32)
    roots[uni["key"]] = uni["count"]
    yield "roots", roots
    prev = None
    triples = None
    for n, (level, floor) in enumerate(zip(levels, EXACT[name], strict=True), 2):
        if name == "wiki" and n in ASSOCIATIONS:
            selected = associations(levels, roots, n, triples)
            table = np.zeros(ASSOCIATIONS[n][1] * 1024**2, dtype=np.uint8)
            mark(table, selected)
            yield f"{n}.evidence", table
            if n == 3:
                exact = level["key"][level["count"] >= floor]
                triples = np.union1d(exact, selected)
            del selected
        keep = level["count"] >= floor
        if name == "talk" and n == 4:
            keep |= conversation_phrases(levels[1], level)
        cur = level[keep]
        # Increasing count thresholds preserve the prefix of every exact entry.
        parent, lengths = np.unique(cur["key"] >> 16, return_counts=True)
        if prev is None:
            indices = parent
        else:
            indices = np.searchsorted(prev["key"], parent)
            if not np.array_equal(prev["key"][indices], parent):
                raise ValueError("Missing n-gram prefix")
        sizes = np.zeros(65536 if prev is None else len(prev), dtype=np.uint32)
        sizes[indices] = lengths
        for label, tensor in offsets(sizes).items():
            yield f"{n}.{label}", tensor
        yield f"{n}.labels", cur["key"].astype(np.uint16)
        # Counts below 16 are exact. Larger ones use eight subdivisions per octave.
        freq = cur["count"].astype(np.float32)
        values = np.where(freq < 16, freq, np.rint(16 + 8 * np.log2(freq / 16)))
        yield f"{n}.count", values.clip(1, 255).astype(np.uint8)
        prev = cur


def export():
    tables = {}
    for name in DOMAINS:
        for label, tensor in domain(LANGUAGE / f"{name}.counts", name):
            tables[f"grams.{name}.{label}"] = tensor
        print(name, sum(t.nbytes for t in tables.values()), flush=True)
    english = json.loads((LANGUAGE / "encoding.json").read_bytes())["english"]
    target = CHECKPOINTS / "grams.safetensors"
    tmp = target.with_suffix(".tmp")
    save_file(tables, str(tmp), metadata={"english": json.dumps(english, separators=(",", ":"))})
    tmp.replace(target)


if __name__ == "__main__":
    export()
