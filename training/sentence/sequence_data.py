"""Train-only text sequences with source boundaries and optional Han word tokens."""

import argparse
import hashlib
import itertools
import json
import re
import string
from array import array
from collections import Counter
from pathlib import Path

import numpy as np
import pyarrow.parquet as pq

from training.corpus.contexts import conversation_documents, is_dev
from training.corpus.language_data import LANGUAGE, protected_text
from training.corpus.prepare import CC, docs, document_split, sentence_key
from training.corpus.spoken import lccc_turns
from training.paths import PROCESSED, RAW, TEST_CASES
from training.recall.grams import DOMAINS, ROW, lookup_counts

DIR = LANGUAGE / "sequences"
PAD, BOS, END, PAUSE, UNKNOWN, LATIN, NUMBER, BREAK = range(8)
SPECIAL = ["<pad>", "<bos>", "<end>", "<pause>", "<unk>", "<latin>", "<number>", "<break>"]
LENGTH = 32
ASCII = string.ascii_lowercase + string.digits
CASED_ASCII = string.ascii_letters + string.digits
CLAUSES = re.compile(r"([一-鿿A-Za-z0-9 \t]+)([^一-鿿A-Za-z0-9 \t]*)")
RUNS = re.compile(r"[一-鿿]+|[a-zA-Z][a-zA-Z0-9]*|[0-9]+")
HAN_CHAR = re.compile(r"[一-鿿]")
INDUSTRY_ELLIPSIS = re.compile(r"(?<=[一-鿿])\.{2,}")
INDUSTRY_PERIOD = re.compile(
    r"(?<=[一-鿿])\.(?=\s|$|[一-鿿\"“‘(（])|(?<=[A-Za-z]{2})\.(?=\s+[一-鿿]|[一-鿿]|$)"
)
WIKI_HEAD = 1600  # Must match prepare.docs, which does not expose the original length.
INDUSTRY_HEAD = 2400
LCCC_TOKEN_CAP = 100_000_000
INDUSTRY_SOURCES = (
    ("news", "industry-news.parquet"),
    ("code", "industry-code.parquet"),
)


def protected():
    excluded = protected_text()
    for group in json.loads((TEST_CASES / "paired.json").read_bytes()).values():
        for _, _, short, _, long in group:
            excluded.update((sentence_key(short), sentence_key(long)))
    return excluded


def frequent_words(han, blocked, size):
    # A dictionary entry must also be attested in the training counts.
    # Average relative frequencies across domains to avoid a wiki size bias.
    source = json.loads((PROCESSED / "dictionary.json").read_bytes())
    words = sorted(
        {
            w
            for w, *_ in source["words"]
            if len(w) in (2, 3) and w not in blocked and all(c in han for c in w)
        }
    )
    keys = np.array(
        [sum(ord(c) << (16 * i) for i, c in enumerate(reversed(w))) for w in words], dtype="<u8"
    )
    rates = np.zeros(len(words))
    for domain in DOMAINS:
        rows = np.memmap(LANGUAGE / f"{domain}.counts", mode="r", dtype=ROW)
        singles = rows["key"].searchsorted(1 << 16)
        rates += lookup_counts(rows, keys) / rows[:singles]["count"].sum()
    # A three-character token saves two decoding steps instead of one.
    ordered = sorted((-(len(w) - 1) * rate, w) for w, rate in zip(words, rates) if rate)
    if len(ordered) < size:
        raise ValueError("Not enough attested Chinese word tokens")
    return [w for _, w in ordered[:size]]


def english_spellings(paths, blocked, limit, *, cased):
    """Rank both vocabularies on identical training occurrences before taking the cutoff."""
    counts = Counter()
    word = re.compile(r"[a-zA-Z][a-zA-Z0-9]+")
    for path in paths:
        with path.open(encoding="utf8") as lines:
            for line in lines:
                forms = word.findall(line)
                if forms and sentence_key(line) not in blocked:
                    counts.update(forms if cased else (w.lower() for w in forms))
    return sorted(counts, key=lambda w: (-counts[w], w))[:limit]


def training_files():
    return [PROCESSED / f"{name}.txt" for name in ("talk", "wiki", "mdn", "extra")] + [
        LANGUAGE / "dialogue.txt"
    ]


def vocabulary(size=16384, blocked=None, *, cased=False):
    counts = json.loads((PROCESSED / "counts.json").read_bytes())
    han = [ch for ch, _ in counts["zh"][:6136]]
    alphabet = CASED_ASCII if cased else ASCII
    if size not in (8192, 10240, 16384):
        raise ValueError("Unsupported vocabulary size")
    if size == 16384 and cased:
        raise ValueError("Case-sensitive experiments require a single-character vocabulary")
    if blocked is None:
        blocked = protected()
    capacity = (8192 if size == 16384 else size) - len(han) - len(SPECIAL) - len(alphabet)
    english = english_spellings(training_files(), blocked, capacity, cased=cased)
    vocab = SPECIAL + han + english
    if size == 16384:
        vocab += frequent_words(set(han), blocked, 8192)
    vocab.extend(alphabet)
    if len(set(vocab)) != size or len(vocab) != size:
        raise ValueError("Incomplete or duplicated vocabulary")
    return vocab


def encode(text, ids):
    """Greedy longest match inside Han runs, never across punctuation or Latin text."""
    result = []
    for run in RUNS.findall(text if "A" in ids else text.lower()):
        if run.isascii():
            if run[0].isalpha() and run in ids:
                result.append(ids[run])
            else:
                result.extend(ids[ch] for ch in run)
            continue
        i = 0
        while i < len(run):
            if i + 3 <= len(run) and (token := ids.get(run[i : i + 3])) is not None:
                i += 3
            elif i + 2 <= len(run) and (token := ids.get(run[i : i + 2])) is not None:
                i += 2
            else:
                token = ids.get(run[i], UNKNOWN)
                i += 1
            result.append(token)
    return result


def boundary(separator, truncated):
    if not separator:
        return BREAK if truncated else END
    if re.search(r"[。！？!?…\n]", separator):
        return END
    return PAUSE if re.search(r"[，,；;：:]", separator) else BREAK


def sequences(text, allowed, blocked, ids, *, truncated=False, consume=False, seen=None):
    # Only the previous clause within a real turn may provide pause context.
    prefix = []
    previous = ""
    for piece, separator in CLAUSES.findall(text):
        key = sentence_key(piece)
        if not key or key in blocked:
            prefix, previous = [], ""
            continue
        if allowed is not None:
            if key not in allowed:
                prefix, previous = [], ""
                continue
            if consume:
                allowed.remove(key)
        elif not (2 <= len(key) <= 90 and len(HAN_CHAR.findall(key)) >= 2):
            prefix, previous = [], ""
            continue
        mark = boundary(separator, truncated)
        body = encode(piece, ids)
        if prefix and previous + key in blocked:
            prefix = []
        # Deduplicate source clauses before tokenization can change their
        # length or collapse two different spellings onto the unknown ID.
        if seen is None:
            yield [BOS] + prefix + body + [mark]
        else:
            source = (previous if prefix else "") + ":" + key + ":" + str(mark)
            signature = hashlib.blake2b(source.encode(), digest_size=12).digest()
            if signature not in seen:
                seen.add(signature)
                yield [BOS] + prefix + body + [mark]
        prefix = body[-12:] + [PAUSE] if mark == PAUSE else []
        previous = key


def windows(seq):
    # An internal cut is never labelled as an end. Adjacent windows share one input.
    for i in range(0, len(seq) - 1, LENGTH):
        yield seq[i : i + LENGTH + 1]


class Writer:
    def __init__(self, path):
        self.path = path
        self.tokens = array("H")
        self.offsets = array("I", [0])
        self.marks = Counter()

    def append(self, seq):
        self.marks[SPECIAL[seq[-1]]] += 1
        for row in windows(seq):
            self.tokens.extend(row)
            self.offsets.append(len(self.tokens))

    def close(self, **metadata):
        np.savez(
            DIR / self.path,
            tokens=np.asarray(self.tokens),
            offsets=np.asarray(self.offsets),
            **metadata,
        )
        print(self.path, len(self.offsets) - 1, len(self.tokens), dict(self.marks), flush=True)


def membership(path):
    with path.open(encoding="utf8") as lines:
        return {sentence_key(line) for line in lines}


def source_docs(domain):
    if domain == "dialogue":
        for _, turns in conversation_documents():
            if not is_dev(turns):
                yield from turns
    else:
        for source, key, text in itertools.takewhile(lambda d: d[0] != "wiki", docs()):
            if source == domain and document_split(source, key) == domain:
                yield text


def wiki_docs(part="wiki"):
    reader = pq.ParquetFile(RAW / "wiki.parquet")
    for batch in reader.iter_batches(512, columns=["id", "text"], use_threads=False):
        for doc in batch.to_pylist():
            if document_split("wiki", doc["id"]) == part:
                text = doc["text"]
                yield text[:WIKI_HEAD], len(text) > WIKI_HEAD


def write_wiki(blocked, ids):
    # Match the exact training file, not arbitrary paragraphs in the same shard.
    allowed = membership(PROCESSED / "wiki.txt") - blocked
    writer = Writer("wiki")
    for text, clipped in wiki_docs():
        for seq in sequences(
            CC.convert(text), allowed, blocked, ids, truncated=clipped, consume=True
        ):
            writer.append(seq)
        if not allowed:
            break
    if allowed:
        raise ValueError(f"{len(allowed)} training wiki clauses have no source")
    writer.close()


VALID_SOURCES = ("talk", "mdn", "wiki", "dialogue")


def dev_documents():
    for domain, key, text in itertools.takewhile(lambda d: d[0] != "wiki", docs()):
        if document_split(domain, key) == "dev":
            yield domain, text, False
    for text, clipped in wiki_docs("dev"):
        yield "wiki", text, clipped


def validation_clauses(blocked):
    # Match exactly the original split, including case. Never guess punctuation from dev.txt.
    pending = set((PROCESSED / "dev.txt").read_text(encoding="utf8").splitlines())
    rows = {name: [] for name in VALID_SOURCES}
    for domain, text, clipped in dev_documents():
        for piece, separator in CLAUSES.findall(CC.convert(text)):
            piece = " ".join(piece.split())
            if piece in pending:
                pending.remove(piece)
                rows[domain].append((piece, boundary(separator, clipped)))
        if not pending:
            break
    if pending:
        raise ValueError(f"Missing source boundaries for {len(pending)} validation clauses")

    # Keep whole conversations in one split. Reject phrases duplicated by any training source.
    held = {}
    for _, turns in conversation_documents():
        if not is_dev(turns):
            continue
        for turn in turns:
            for piece, sep in CLAUSES.findall(CC.convert(turn)):
                key = sentence_key(piece)
                if 2 <= len(key) <= 90 and key not in blocked and re.search("[一-鿿]", key):
                    held.setdefault(key, (piece.strip(), boundary(sep, False)))
    for path in training_files():
        with path.open(encoding="utf8") as lines:
            for line in lines:
                held.pop(sentence_key(line), None)
    # Bound dialogue evaluation by the largest natural source, independently of tokenization.
    limit = max(map(len, rows.values()))
    keys = sorted(held, key=lambda k: hashlib.sha256(k.encode()).digest())
    rows["dialogue"] = [held[k] for k in keys[:limit]]
    return rows


def normalize_industry(text):
    text = CC.convert(text)
    text = INDUSTRY_ELLIPSIS.sub("…", text)
    return INDUSTRY_PERIOD.sub("。", text)


def write_industry(name, filename, blocked, ids, seen):
    path = RAW / filename
    if not path.is_file():
        raise FileNotFoundError(f"Missing raw corpus archive: {path}")
    writer = Writer(name)
    reader = pq.ParquetFile(path)
    for batch in reader.iter_batches(512, columns=["text"], use_threads=False):
        for doc in batch.to_pylist():
            text = doc["text"]
            if not text:
                continue
            clipped = len(text) > INDUSTRY_HEAD
            for seq in sequences(
                normalize_industry(text[:INDUSTRY_HEAD]),
                None,
                blocked,
                ids,
                truncated=clipped,
                seen=seen,
            ):
                writer.append(seq)
    writer.close()


def write_lccc(blocked, ids, seen):
    writer = Writer("lccc")
    for turn in lccc_turns():
        # Deterministically sample ~55% of turns across the archive to cover all
        # topics while keeping GPU packed corpus memory comfortably bounded.
        if hashlib.blake2b(turn.encode(), digest_size=4).digest()[0] >= 140:
            continue
        for seq in sequences(turn, None, blocked, ids, seen=seen):
            writer.append(seq)
        if len(writer.tokens) >= LCCC_TOKEN_CAP:
            break
    writer.close()


def write_validation(ids, blocked):
    rows = validation_clauses(blocked)
    writer = Writer("dev")
    ends = []
    for name in VALID_SOURCES:
        if not rows[name]:
            raise ValueError(f"Empty validation source: {name}")
        for text, marker in rows[name]:
            writer.append([BOS] + encode(text, ids) + [marker])
        ends.append(len(writer.offsets) - 1)
    writer.close(source_ends=np.asarray(ends))
    return {sentence_key(text) for items in rows.values() for text, _ in items}


def prepare(size=16384, *, cased=False):
    DIR.mkdir(parents=True, exist_ok=True)
    blocked = protected()
    vocab = vocabulary(size, blocked, cased=cased)
    suffix = len(CASED_ASCII if cased else ASCII)
    print("vocabulary", len(vocab), "ASCII", suffix, "Han words", 8192 if size == 16384 else 0, flush=True)
    (DIR / "vocab.json").write_text(json.dumps(vocab, ensure_ascii=False), encoding="utf8")
    ids = {word: i for i, word in enumerate(vocab)}
    valid_keys = write_validation(ids, blocked)
    train_blocked = blocked | valid_keys
    write_wiki(blocked, ids)
    seen = set()
    for domain in ("talk", "mdn", "dialogue"):
        writer = Writer(domain)
        allowed = membership((LANGUAGE if domain == "dialogue" else PROCESSED) / f"{domain}.txt")
        for text in source_docs(domain):
            for seq in sequences(CC.convert(text), allowed, blocked, ids, seen=seen):
                writer.append(seq)
        writer.close()
    del allowed
    for name, filename in INDUSTRY_SOURCES:
        write_industry(name, filename, train_blocked, ids, seen)
    write_lccc(train_blocked, ids, seen)
    del seen
    writer = Writer("extra")
    with (PROCESSED / "extra.txt").open(encoding="utf8") as lines:
        for piece in lines:
            if sentence_key(piece) not in blocked:
                writer.append([BOS] + encode(piece, ids) + [BREAK])
    writer.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--vocab-size", type=int, choices=(8192, 10240, 16384), default=16384)
    parser.add_argument("--cased", action="store_true", help="Preserve ASCII case for single-character vocabularies")
    parser.add_argument("--output", type=Path, default=DIR)
    args = parser.parse_args()
    DIR = args.output
    prepare(args.vocab_size, cased=args.cased)
