"""Estimate new combinations by sharing two-character contexts in both directions."""
from collections import Counter, defaultdict
import json
import math
import re

import numpy as np

from contexts import CHAT, chat_documents, is_dev
from dictionaries import BASE, fields
from fetch import SOURCES, verify
from language_data import LANGUAGE, protected_text
from train_grams import ROW
from paths import PROCESSED, RAW


def phrases(lines, blocked):
    counts = {}
    for row in fields(lines):
        if len(row) != 3 or not row[2].isdecimal():
            continue
        word, count = row[0], int(row[2])
        if count > 0 and word not in blocked and re.fullmatch("[一-鿿]{3,4}", word):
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


def support(counts, cn, endings, talk, wiki):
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
            if ch in endings or talk.get(ch, 0) <= wiki.get(ch, 0):
                continue
            donor, weight = near[0]
            cost, short = singles[ch]
            reference = (singles if len(donor) == 1 else pairs).get(donor)
            clear = (reference and cost > reference[0] + 1 and weight >= .18
                     and (len(near) == 1 or weight >= 1.5 * near[1][1]))
            particle = suffix and sum(w in endings for w, _ in near) >= 3
            if suffix and any(w in endings for w, _ in cn[short][:8]):
                continue
            if not (clear or particle):
                continue
            # Transfer support for a context, never the donor's spelling.
            votes = Counter()
            for word, similarity in near:
                if (clear and (word == donor or len(donor) == 2)) or (particle and word in endings):
                    for pair, count in table[word].items():
                        if pair in pairs and count >= 150:
                            votes[pair] += similarity**2 * min(10000 if word == donor else 3000, count)
            for pair, value in votes.items():
                pair_cost, long = pairs[pair]
                if value < 15 or pair_cost > 13.5:
                    continue
                keys, text = (long + short, pair + ch) if suffix else (short + long, ch + pair)
                if keys in cn and cn[keys][0][1] < 12:
                    continue
                score = round(math.log(value), 3)
                priors[keys].append((text, 2 if suffix else 1, score))
    return priors


def phrase_counts():
    source = RAW / BASE
    verify(source, BASE, json.loads(SOURCES.read_bytes())[BASE], False)
    with source.open(encoding="utf8") as f:
        return phrases(f, protected_text())


def learned_contexts(cn, endings, closers):
    import dialogue

    talk, wiki = rates("talk"), rates("wiki")
    source = RAW / BASE
    verify(source, BASE, json.loads(SOURCES.read_bytes())[BASE], False)
    blocked = protected_text()
    with source.open(encoding="utf8") as lines:
        contexts = support(phrases(lines, blocked), cn, endings, talk, wiki)
        lines.seek(0)
        spoken = dialogue.learn(lines, blocked, closers, talk, wiki)
    verify(RAW / CHAT, CHAT, json.loads(SOURCES.read_bytes())[CHAT], False)
    training = (turns for turns in chat_documents() if not is_dev(turns))
    with (PROCESSED / "talk.txt").open(encoding="utf8") as verified:
        spoken.update(dialogue.reply_scores(training, verified, cn, blocked))
    return contexts, spoken
