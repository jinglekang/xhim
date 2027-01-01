"""Supplement real decoder competition with short clauses and unseen article tails."""
from collections import Counter, defaultdict
from concurrent.futures import ProcessPoolExecutor
from itertools import repeat
import json
import random
import re

import numpy as np
import pyarrow.parquet as pq

from training.corpus.flypy import encode
from training.corpus.language_data import SHARDS
from training.corpus.prepare import CC, document_split, sentence_key
from training.paths import PROCESSED, RAW, RETRIEVAL_LEXICON
from training.sentence.sequence_data import BOS, DIR, END, PAUSE, protected
from training.sentence.word_context import (
    UNK, index, segment, training_files, vocabulary, word_classes,
)

BRIEF = {"talk": 2400, "mdn": 1600, "dialogue": 8000}
HAN = re.compile("[一-鿿]")
HAN_SPAN = re.compile("[一-鿿]+")
LATIN = re.compile("[a-zA-Z]+")
PAUSES = "，,；;：:"
MARKS = PAUSES + "。？?！!、…\n（）()《》“”‘’「」『』"
SPAN = re.compile(r"[一-鿿A-Za-z0-9 \t]+")
NOISE = re.compile(r"\d|[a-zA-Z]\s+[a-zA-Z]|(.)\1{3}")
HEAD = 6000  # Same article prefix as language_data.wikipedia.


def role(tag):
    if tag in "dupcry":  # adverb, particle, preposition, conjunction, pronoun, modal
        return "f"
    return tag if tag in "nva" else "-"


def pivots(words, codes, tags, counts):
    """Common syllables with competing function and lexical readings."""
    groups = defaultdict(Counter)
    common = {}
    for word, code, tag in zip(words, codes, tags, strict=True):
        if len(word) == 1 and tag != "-" and counts.get(word, 0) >= 128:
            groups[code][tag] += int(counts[word])
            common[word] = code
    eligible = {code for code, dist in groups.items()
                if min(dist["f"], dist.total()-dist["f"])*100 >= dist.total()}
    return {word for word, code in common.items() if code in eligible}


def catalogue(vocab):
    words, costs, codes = vocabulary(json.loads(RETRIEVAL_LEXICON.read_bytes())["cn"])
    tags = [role(t) for t in word_classes(words)]
    counts = np.zeros(len(vocab), dtype=np.int64)
    for domain in BRIEF:
        with np.load(DIR / f"{domain}.npz") as data:
            counts += np.bincount(data["tokens"], minlength=len(vocab))
    return index(words, costs), words, tags, pivots(words, codes, tags, dict(zip(vocab, counts)))


def ambiguity(ids, words, tags, competing):
    # Use POS only for sampling. Prefer rare terminal predicates over generic compounds.
    roles = "".join(tags[i] for i in ids)
    found = {}
    for i, token in enumerate(ids):
        word = words[token]
        if word in competing:
            if roles[i] == "v":
                if i+1 == len(ids):
                    return "predicate-end", i
                if "n" in roles[i+1:i+3]:
                    found["verb-object"] = i
            elif roles[i] == "n" and i and roles[i-1] == "v":
                found["verb-object"] = i-1
            elif roles[i] == "f":
                found["function-end" if i+1 == len(ids) else "function-more"] = i
        elif len(word) > 1 and any(ch in competing for ch in word):
            found["compound"] = i
    for kind in ("verb-object", "function-end", "function-more", "compound"):
        if kind in found:
            return kind, found[kind]


def clauses(tokens, offsets, vocab, catalog, excluded, rng):
    valid = (tokens[offsets[:-1]] == BOS) & np.isin(tokens[offsets[1:]-1], [END, PAUSE])
    positions = np.flatnonzero(valid)
    rng.shuffle(positions)
    dictionary, words, tags, competing = catalog
    for j in positions:
        row = tokens[offsets[j]+1:offsets[j+1]-1].tolist()
        split = row.index(PAUSE) if PAUSE in row else -1
        body = "".join(vocab[i] for i in row[split+1:])
        left = "".join(vocab[i] for i in row[:split]) if split > 0 else ""
        if not 2 <= len(body) <= 15 or not HAN_SPAN.fullmatch(body) or body in excluded:
            continue
        if left and (not HAN_SPAN.fullmatch(left) or left in excluded):
            continue
        ids = segment(body, dictionary)
        if UNK in ids or not (choice := ambiguity(ids, words, tags, competing)):
            continue
        kind, pivot = choice
        # Emit the complete clause, real pause history, or a word-aligned suffix
        # beginning no later than the competing token.
        context, mode = (left+"，", "pause") if left else ("", "fresh")
        if not left and pivot and len(body) > 4 and rng.random() < .42:
            cuts = [q for q in range(1, pivot+1) if 2 <= sum(len(words[i]) for i in ids[q:]) <= 8]
            if cuts:
                cut = rng.choice(cuts)
                context = "".join(words[i] for i in ids[:cut])
                mode, body = "ongoing", body[len(context):]
                if context in excluded or body in excluded:
                    continue
        if len(body) <= 12:
            yield (kind, mode, len(body) <= 5, tokens[offsets[j+1]-1] == END), (context, body)


def balanced(rows, rng, quota, excluded):
    """Round-robin strata after a reproducible shuffle of source positions."""
    bins = defaultdict(list)
    for i, (key, row) in enumerate(rows, 1):
        bins[key].append(row)
        if i >= quota*16:
            break
    keys = list(bins)
    rng.shuffle(keys)
    while quota and keys:
        for key in keys[:]:
            if not bins[key]:
                keys.remove(key)
                continue
            context, target = bins[key].pop()
            if target in excluded:
                continue
            code = encode(target)
            if code and len(code) == 2*len(target):
                yield code, context, target
                excluded.add(target)
                quota -= 1
                if not quota:
                    return


def brief_samples(excluded):
    rng = random.Random(6131)
    vocab = json.loads((DIR / "vocab.json").read_bytes())
    catalog = catalogue(vocab)
    samples = []
    for domain, quota in BRIEF.items():
        with np.load(DIR / f"{domain}.npz") as data:
            rows = clauses(data["tokens"], data["offsets"], vocab, catalog, excluded, rng)
            samples.extend(balanced(rows, rng, quota, excluded))
    rng.shuffle(samples)
    return samples


def article_clauses(text):
    """Take complete clauses beyond the original training prefix, before conversion."""
    text = text[HEAD:]
    previous = None
    for match in SPAN.finditer(text):
        a, b = match.span()
        raw = match.group()
        prior, previous = previous, None
        if not a or text[a-1] not in MARKS or b < len(text) and text[b] not in MARKS:
            continue
        body = "".join(raw.split())
        if len(raw) > 32 or len(body) < 3 or not HAN.search(body) or NOISE.search(raw):
            continue
        latin = LATIN.findall(body)
        if latin:
            if (len(body) > 24 or max(map(len, latin)) < 2 or len(latin) > 2
                    or sum(map(len, latin)) > len(body)-2):
                continue
        elif len(body) > 15:
            continue
        context = ""
        if prior and prior[1]+1 == a and text[a-1] in PAUSES and len(prior[0]) <= 12:
            context = prior[0]+text[a-1]
        previous = body, b
        yield bool(latin), (context, body)


def articles(shard, seed):
    path = RAW / ("wiki.parquet" if shard == 1 else f"wiki-{shard}.parquet")
    rng = random.Random(seed+shard)
    output = [], []
    for batch in pq.ParquetFile(path).iter_batches(512, columns=["id", "text"], use_threads=False):
        for doc in batch.to_pylist():
            if len(doc["text"]) <= HEAD or document_split("wiki", doc["id"]) != "wiki":
                continue
            choices = [], []
            for mixed, row in article_clauses(doc["text"]):
                choices[mixed].append(row)
            for dest, pool in zip(output, choices):
                if pool:
                    dest.extend(rng.sample(pool, min(len(pool), 12)))
    return output


def unique(rows, excluded, limit):
    seen = set()
    for prefix, raw in rows:
        target = CC.convert(raw)
        key = sentence_key(target)
        if key in excluded or key in seen or not SPAN.fullmatch(target):
            continue
        if LATIN.findall(raw) != LATIN.findall(target):
            raise ValueError("Case changed during conversion")
        context = CC.convert(prefix)
        if context and (sentence_key(context[:-1]) in excluded or sentence_key(context[:-1]+target) in excluded):
            context = ""
        seen.add(key)
        yield context, target
        if len(seen) >= limit:
            return


def overlap(path, wanted):
    with path.open(encoding="utf8") as lines:
        return {key for line in lines if (key := sentence_key(line)) in wanted}


def wiki_samples(excluded, seed=7117, quotas=(24000, 12000)):
    # Article tails might quote previously observed text. Match candidates against
    # all existing training shards without keeping the entire corpus in memory.
    pools = [], []
    with ProcessPoolExecutor(5) as workers:
        for chunks in workers.map(articles, range(SHARDS), repeat(seed)):
            for pool, chunk in zip(pools, chunks):
                pool.extend(chunk)
        fresh = []
        for i, (pool, quota) in enumerate(zip(pools, quotas)):
            random.Random(seed+i).shuffle(pool)
            fresh.append(list(unique(pool, excluded, 3*quota)))
        wanted = {sentence_key(target) for rows in fresh for _, target in rows}
        sources = [*training_files(), PROCESSED / "wiki.txt", PROCESSED / "extra.txt"]
        used = set().union(*workers.map(overlap, sources, repeat(wanted)))
    samples = []
    for rows, quota in zip(fresh, quotas):
        for context, target in rows:
            if sentence_key(target) in used:
                continue
            code = encode(target)
            if code and 4 <= len(code) <= 48:
                samples.append((code, context, target))
                quota -= 1
                if not quota:
                    break
    random.Random(seed).shuffle(samples)
    return samples


def exclude(samples, excluded):
    for _, context, target in samples:
        excluded.add(sentence_key(target))
        excluded.add(sentence_key(context+target))


def supplement(samples):
    excluded = protected()
    exclude(samples, excluded)
    brief = brief_samples(excluded)
    exclude(brief, excluded)
    for _, target in json.loads((PROCESSED / "pairs.json").read_bytes()):
        excluded.add(sentence_key(target))
    for targets in json.loads((PROCESSED / "context_train.json").read_bytes()).values():
        excluded.update(sentence_key(target) for target in targets)
    return brief, wiki_samples(excluded)
