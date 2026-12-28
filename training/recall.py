"""Calibrate the deployment index using only training counts and verified readings."""
import json
import math

import numpy as np

from dictionaries import BASE, OTHER_FREQUENCIES, fields, key, load_dictionary
from language_data import LANGUAGE
from paths import PROCESSED, RAW, REPORTS
from rank import learned_endings
from train_grams import ROW, lookup_counts

MIN_FREQUENCY = 1500
WORD_LIMIT = 8  # Lexicon::chinese_edges


def corpus_counts(words):
    # corpus.rs packs 2–4 BMP characters in the high-to-low order of a u64.
    terms = sorted({word for word, *_ in words})
    ids = np.fromiter((int.from_bytes(w.encode("utf-16-be"), "big") for w in terms),
                      dtype=np.uint64)
    columns = []
    for name in ("wiki", "talk", "mdn"):
        rows = np.memmap(LANGUAGE / f"{name}.counts", dtype=ROW, mode="r")
        columns.append(lookup_counts(rows, ids).tolist())
    return dict(zip(terms, zip(*columns, strict=True), strict=True))


def verified_readings(lines, wanted):
    # A reading in the source can be below its source-specific training floor.
    verified = set()
    for row in fields(lines):
        if len(row) != 3 or row[0] not in wanted:
            continue
        seq = list(map(key, row[1].split()))
        if len(seq) == len(row[0]) and all(seq):
            verified.add((row[0], "".join(seq)))
    return verified


def augment(cn, words, counts, source, english, endings):
    updates = {}
    additions = {}
    wanted = set()
    for word, keys, freq, sources in words:
        original = cn.get(keys, ())
        if freq < MIN_FREQUENCY or len(original) >= WORD_LIMIT:
            continue
        wiki, talk, mdn = counts[word]
        # Account for the much larger Wikipedia corpus.
        evidence = wiki + 60*talk + 30*mdn
        pair = word, keys
        support = math.sqrt(freq * (evidence + 1))
        if any(w == word for w, _ in original):
            # Keep strong existing homophone preferences and English conflicts intact.
            if keys in english or original[0][1] < 10:
                continue
            updates.setdefault(keys, {})[word] = round(math.log(65e6 / (.08*support)), 3)
            continue
        # Keep final particles independent for context-sensitive ending scores.
        if word[-1] in endings:
            continue
        if len(word) == 2:
            corroborated = BASE in sources and any(s in sources for s in OTHER_FREQUENCIES)
            if not (freq >= 4000 or evidence >= 3000
                    or (corroborated and freq >= 2000 and wiki + talk + mdn >= 300)):
                continue
        elif len(word) != 3 or freq < 14000:
            continue
        else:
            # If typing the third syllable only appends its default character,
            # keep the existing boundary available to the following word.
            prefix, last = cn.get(keys[:4]), cn.get(keys[4:])
            if prefix and last and prefix[0][0] + last[0][0] == word:
                continue
        if BASE not in sources:
            wanted.add(word)
        # Bound the influence of corpus size, including rare terms with zero counts.
        weight = max(.005*freq, min(.025*freq, .008*support))
        additions[pair] = (weight, BASE in sources)

    verified = verified_readings(source, wanted) if wanted else set()
    for (word, keys), (weight, from_base) in additions.items():
        if from_base or (word, keys) in verified:
            cost = round(math.log(65e6 / weight), 3)
            updates.setdefault(keys, {})[word] = cost
    for keys, costs in updates.items():
        rows = cn.setdefault(keys, [])
        for row in rows:
            row[1] = min(row[1], costs.pop(row[0], row[1]))
        extra = sorted(costs.items(), key=lambda pair: pair[1])
        rows.extend([w, cost] for w, cost in extra[:WORD_LIMIT-len(rows)])
        rows.sort(key=lambda row: row[1])


def deployment_lexicon():
    lex = json.loads((PROCESSED / "lexicon.json").read_bytes())
    data, report = load_dictionary()
    trained = json.loads((REPORTS / "words.json").read_bytes())
    if trained["dictionary_sha256"] != report["sha256"]:
        raise ValueError("Dictionary differs from the word scorer. Re-run training/train_words.py")
    words = data["words"]
    with (RAW / BASE).open(encoding="utf8") as source:
        counts = corpus_counts(row for row in words if row[2] >= MIN_FREQUENCY)
        augment(lex["cn"], words, counts, source, lex["en"], learned_endings())
    return json.dumps(lex, ensure_ascii=False, separators=(",", ":")).encode("utf8")
