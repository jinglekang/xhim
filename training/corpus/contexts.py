"""Build homophone contrasts from whole documents, before extracting left contexts."""
from collections import Counter, defaultdict
import hashlib
import json
import random
import re

import pyarrow.parquet as pq

from training.corpus.dictionaries import held_out
from training.corpus.flypy import encode
from training.corpus.prepare import SPLIT
from training.paths import PROCESSED, RAW, TEST_CASES

CASES = TEST_CASES / "context.json"
TRAIN = PROCESSED / "context_train.json"
EVAL = PROCESSED / "context_keys.json"
HAN = re.compile("[一-鿿]{3,}")
MIN_SUPPORT = 24
CHAT = "hundredcv-chat.jsonl"


def chat_documents():
    with (RAW / CHAT).open(encoding="utf8") as lines:
        for line in lines:
            turns = json.loads(line)["dialog"]
            yield [re.sub(r"^user[12][:：]\s*", "", s) for s in turns]


def conversation_documents():
    for turns in chat_documents():
        yield "chat", turns
    for batch in pq.ParquetFile(RAW / "smol-rewrite-zh.parquet").iter_batches(2048):
        for record in batch.to_pylist():
            yield "rewrite", [m["content"] for m in record["messages"]
                              if m["role"] in ("user", "assistant")]


def documents():
    yield from conversation_documents()
    # Include existing training splits only, to retain technical and everyday
    # senses which are rare in the dialogue sources.
    for source in ("talk", "mdn"):
        with (PROCESSED / f"{source}.txt").open(encoding="utf8") as lines:
            for line in lines:
                yield source, [line.strip()]


def is_dev(lines):
    # Related turns and both versions of a rewritten message must stay together.
    digest = hashlib.sha256("\n".join(lines).encode()).digest()
    return digest[0] < 26


def unique_readings(lex):
    codes = defaultdict(set)
    for k, entries in lex.items():
        if len(k) == 4:
            for w, _ in entries:
                if len(w) == 2:
                    codes[w].add(k)
    # Without phonetic annotation a polyphonic spelling is not a reliable label.
    return {w: next(iter(ks)) for w, ks in codes.items() if len(ks) == 1}


def readings():
    lex = json.loads((PROCESSED / "lexicon.json").read_text(encoding="utf8"))["cn"]
    unique = unique_readings(lex)
    counts = Counter(unique.values())
    return {w: k for w, k in unique.items() if counts[k] > 1}


def prepare():
    cases = json.loads(CASES.read_text(encoding="utf8"))
    checks = {group: [[ctx, encode(word), word] for ctx, word in rows]
              for group, rows in cases.items()}
    checks["joined"] = [["", encode(ctx)+k, ctx+w] for ctx, k, w in checks["pairs"]]
    blocked = held_out()
    blocked.update(line.strip().replace(" ", "").casefold()
                   for line in (PROCESSED / "dev.txt").read_text(encoding="utf8").splitlines())
    blocked.update(ctx + w for rows in cases.values() for ctx, w in rows)
    codes = readings()
    seen = set()
    held = {ctx[-4:] for ctx, _ in cases["pairs"]}
    held.update(w[:-2][-4:] for _, w in cases["phrases"] if len(w) > 2)
    pool = defaultdict(set)
    samples = defaultdict(Counter)
    counts = Counter()
    for source, lines in documents():
        dev = source in ("chat", "rewrite") and is_dev(lines)
        for line in lines:
            for piece in SPLIT.split(line):
                text = piece.replace(" ", "").casefold()
                if not 3 <= len(text) <= 90 or text in seen or text in blocked:
                    continue
                seen.add(text)
                if dev:
                    # Evaluate complete clause endings. Keep both competing words
                    # for each sampled key so the majority word cannot dominate.
                    if len(text) >= 6 and text[-2:] in codes and HAN.fullmatch(text):
                        pool[text[-2:]].add(text[:-2])
                    continue
                for span in HAN.findall(text):
                    for i in range(1, len(span)-1):
                        word = span[i:i+2]
                        if word in codes:
                            samples[word][span[max(0, i-4):i]] += 1
                            counts[source] += 1
    groups = defaultdict(list)
    for word, left in samples.items():
        if len(left) >= MIN_SUPPORT:
            groups[codes[word]].append(word)
    rng = random.Random(1138)
    groups = {k: sorted(ws) for k, ws in sorted(groups.items()) if len(ws) > 1}
    pairs = [(k, [w for w in ws if len(pool[w]) >= 2]) for k, ws in groups.items()]
    pairs = [(k, ws) for k, ws in pairs if len(ws) >= 2]
    checks["dialog"] = []
    for k, words in rng.sample(pairs, 150):
        for w in rng.sample(words, 2):
            ctx = rng.choice(sorted(pool[w]))
            checks["dialog"].append([ctx, k, w])
            held.add(ctx[-4:])
    # Remove the complete visible four-character window for every evaluation
    # context, even if another document uses a different continuation.
    training = {}
    for k, words in groups.items():
        group = {w: {c: n for c, n in samples[w].items() if c not in held and c+w not in blocked}
                 for w in words}
        group = {w: rows for w, rows in group.items() if len(rows) >= MIN_SUPPORT}
        if len(group) > 1:
            training[k] = group
    TRAIN.write_text(json.dumps(training, ensure_ascii=False), encoding="utf8")
    EVAL.write_text(json.dumps(checks, ensure_ascii=False), encoding="utf8")
    print("Matched windows", dict(counts), "groups", len(training),
          "words", sum(map(len, training.values())), "cases", {k: len(v) for k, v in checks.items()})


if __name__ == "__main__":
    prepare()
