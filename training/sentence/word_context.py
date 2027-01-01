"""Segment training text and mine same-spelling competitors before MMI."""
from pathlib import Path

import numpy as np

from training.paths import PROCESSED

LANGUAGE = PROCESSED / "language"
SPECIAL = ["<unk>", "<bos>", "<eos>", "<en>", "<num>"]
UNK, BOS, EOS, LATIN, NUMBER = range(len(SPECIAL))
MAX_VOCAB = 65536


def preferred_spellings(cn):
    best = {}
    for key, entries in cn.items():
        for word, cost in entries:
            if word and (cost, key) < best.get(word, (float("inf"), "")):
                best[word] = cost, key
    return best


def vocabulary(cn):
    """Always include single-character fallbacks, then the cheapest dictionary words."""
    best = preferred_spellings(cn)
    words = sorted(best, key=lambda word: (len(word) != 1, best[word], word))
    if not words or len(words[0]) != 1 or sum(len(w) == 1 for w in words) > MAX_VOCAB-len(SPECIAL):
        raise ValueError("Invalid single-character dictionary")
    words = SPECIAL + words[:MAX_VOCAB-len(SPECIAL)]
    codes = [best[w][1] for w in words[len(SPECIAL):]]
    groups = np.zeros(len(words), dtype=np.uint32)
    groups[:len(SPECIAL)] = np.arange(len(SPECIAL))
    groups[len(SPECIAL):] = np.unique(codes, return_inverse=True)[1] + len(SPECIAL)
    costs = [255, 0, 0, 0, 0] + [round(best[w][0]*8) for w in words[len(SPECIAL):]]
    return words, np.clip(costs, 0, 255).astype("u1"), groups


def index(words, costs):
    entries = {word: (i, int(costs[i])) for i, word in enumerate(words)}
    widths = {}
    for word in words[len(SPECIAL):]:
        widths[word[-1]] = max(widths.get(word[-1], 0), len(word))
    return entries, widths


def segment(text, dictionary):
    """Shortest path over a Han span. Prefer the shorter last token on ties."""
    entries, widths = dictionary
    n = len(text)
    steps = [0]*(n+1)
    path = [(0, 0)]*(n+1)
    for i in range(1, n+1):
        token, cost = entries.get(text[i-1], (UNK, 255))
        start, score = i-1, steps[i-1] + cost
        width = widths.get(text[i-1], 1)
        for j in range(i-2, max(i-width-1, -1), -1):
            edge = entries.get(text[j:i])
            if edge and steps[j]+edge[1] < score:
                start, score, token = j, steps[j]+edge[1], edge[0]
        steps[i] = score
        path[i] = start, token
    result = []
    while n:
        n, token = path[n]
        result.append(token)
    return result[::-1]


def training_files():
    # Omitting synthetic templates prevents repetitions from distorting stopping rates.
    yield PROCESSED / "talk.txt"
    yield LANGUAGE / "dialogue.txt"
    yield PROCESSED / "mdn.txt"
    for shard in range(18):
        yield LANGUAGE / f"wiki-{shard}.txt"


def word_classes(words):
    from importlib.util import find_spec

    path = Path(find_spec("jieba").origin).with_name("dict.txt")
    with path.open(encoding="utf8") as source:
        tags = {row[0]: row[-1][0] for line in source if len(row := line.split()) == 3}
    return SPECIAL + [tags.get(w, "-") for w in words[len(SPECIAL):]]
