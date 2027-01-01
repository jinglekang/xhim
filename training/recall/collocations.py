"""Estimate new combinations by sharing two-character contexts in both directions."""
from collections import Counter, defaultdict
import json
import math
import re

import numpy as np

from training.corpus.dictionaries import BASE, fields, key
from training.corpus.fetch import verify
from training.corpus.language_data import LANGUAGE, protected_text
from training.paths import RAW, SOURCES
from training.recall.grams import ROW


def phrases(lines, blocked, readings=None):
    counts = {}
    for row in fields(lines):
        if len(row) != 3 or not row[2].isdecimal():
            continue
        word, count = row[0], int(row[2])
        if count > 0 and word not in blocked and re.fullmatch("[一-鿿]{3,4}", word):
            if readings is not None:
                syllables = [key(part) for part in row[1].split()]
                if len(syllables) != len(word) or not all(syllables):
                    continue
                spelling = "".join(syllables)
                readings[word, spelling] = max(readings.get((word, spelling), 0), count)
            counts[word] = max(counts.get(word, 0), count)
    return counts


def profiles(counts, suffix):
    # Compare contexts of equal length, even for words of different lengths.
    table = defaultdict(dict)
    frequency = Counter()
    for text, n in counts.items():
        word, context = (text[2:], text[:2]) if suffix else (text[:-2], text[-2:])
        table[word][context] = n
        frequency[context] += 1
    return {w: contexts for w, contexts in table.items() if len(contexts) >= 40}, frequency


def neighbours(table, frequency, singles, pairs):
    # Sublinear counts limit the impact of fixed expressions. Discount
    # ubiquitous contexts and prefer donors with a broader vocabulary.
    inverse = defaultdict(list)
    norm = {}
    for word, contexts in table.items():
        norm[word] = sum(n**.24 / frequency[c]**.4 for c, n in contexts.items())
        for c, n in contexts.items():
            inverse[c].append((word, n**.12))
    for ch, (cost, _) in singles.items():
        if cost < 9 or ch not in table:
            continue
        contexts = table[ch]
        if 2 * sum(c in pairs for c in contexts) < len(contexts):
            continue
        dot = Counter()
        overlap = Counter()
        for c, n in contexts.items():
            scale = n**.12 / frequency[c]**.4
            for word, weight in inverse[c]:
                dot[word] += scale * weight
                overlap[word] += 1
        scores = Counter({word: value / (norm[ch]**.66 * norm[word]**.34)
                          for word, value in dot.items()
                          if ch not in word and overlap[word] >= 10
                          and len(table[word]) > 1.4 * len(contexts)})
        if scores:
            yield ch, scores.most_common(8)


def rates(name):
    rows = np.memmap(LANGUAGE / f"{name}.counts", dtype=ROW, mode="r")
    han = rows[slice(*np.searchsorted(rows["key"], [0x4e00, 0xa000]))]
    total = int(han["count"].sum())
    return {chr(int(k)): int(n) / total for k, n in han}


def support(counts, cn, endings, talk, wiki, readings=None):
    singles, pairs = {}, {}
    for code, rows in cn.items():
        if len(code) not in (2, 4):
            continue
        index = singles if len(code) == 2 else pairs
        for word, cost in rows[:32 if len(code) == 2 else 8]:
            if word not in index or cost < index[word][0]:
                index[word] = cost, code
    priors = defaultdict(list)
    for suffix in (False, True):
        table, frequency = profiles(counts, suffix)
        for ch, near in neighbours(table, frequency, singles, pairs):
            donor, weight = near[0]
            cost, short = singles[ch]
            reference = (singles if len(donor) == 1 else pairs).get(donor)
            clear = (reference and cost > reference[0] + 1 and weight >= .18
                     and (len(near) == 1 or weight >= 1.5 * near[1][1]))
            particle = suffix and sum(w in endings for w, _ in near) >= 3
            if not (clear or particle or (suffix and ch in endings)):
                continue
            if suffix and ch not in endings and any(w in endings for w, _ in cn[short][:8]):
                continue
            if ch not in endings and talk.get(ch, 0) <= wiki.get(ch, 0):
                continue
            # Reading-specific observations are added below. Keep inferred
            # votes separate so a match cannot borrow another pronunciation.
            votes = Counter({word: 0. for word in table[ch] if word in pairs})
            transfer = ch not in endings
            for word, similarity in near if transfer else ():
                if (clear and (word == donor or len(donor) == 2)) or (particle and word in endings):
                    for pair, count in table[word].items():
                        if pair in pairs and count >= 150:
                            # Normalize for small similarities among many
                            # interchangeable endings, retaining the context
                            # of a strong donor without borrowing its text.
                            weight = similarity if particle else similarity**2
                            votes[pair] += weight * min(10000 if word == donor else 3000, count)
            for pair, value in votes.items():
                pair_cost, long = pairs[pair]
                keys, text = (long + short, pair + ch) if suffix else (short + long, ch + pair)
                direct = (readings.get((text, keys), 0) if readings is not None
                          else table[ch].get(pair, 0))
                if pair in table[ch] and not direct:
                    continue
                value += direct
                if value < 15 or (pair_cost > 13.5 and not direct) or keys in cn:
                    continue
                score = round(min(math.log(value), 10.), 3)
                priors[keys].append((text, 2 if suffix else 1, score))
    # Some short clauses have only a few direct observations but also
    # occur with a following conversational ending. A distinct extension
    # corroborates the stem without manufacturing a new spelling.
    extended = {word[:-1] for word in counts if len(word) == 4 and word[-1] in endings}
    for word in sorted(extended & counts.keys()):
        if word[:2] not in pairs or word[-1] not in singles or counts[word] < 20:
            continue
        keys = pairs[word[:2]][1] + singles[word[-1]][1]
        count = counts[word] if readings is None else readings.get((word, keys), 0)
        if (count >= 20 and keys not in cn
                and not any(entry[0] == word for entry in priors.get(keys, ()))):
            priors[keys].append((word, 2, round(min(math.log(count), 10.), 3)))
    return priors


def learned_contexts(cn, endings):
    source = RAW / BASE
    verify(source, BASE, json.loads(SOURCES.read_bytes())[BASE], False)
    with source.open(encoding="utf8") as lines:
        readings = {}
        counts = phrases(lines, protected_text(), readings)
    return support(counts, cn, endings, rates("talk"), rates("wiki"), readings)
