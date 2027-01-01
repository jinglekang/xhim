"""Build pronunciation pairs and English continuations from pinned sources."""
from collections import Counter, defaultdict
from functools import lru_cache
import hashlib
import json
import random
import re

from opencc import OpenCC
from pypinyin import lazy_pinyin
from pypinyin.contrib.tone_convert import to_normal

from training.corpus.fetch import verify
from training.corpus.prepare import sentence_key
from training.corpus.flypy import encode, syllable
from training.paths import PROCESSED, RAW, REPORTS, SOURCES, ensure_directories

# Source-specific frequency floors by length, and the reference frequency for
# an ordinary positive. A default weight in a specialist list is not a count.
BASE = "jichu.dict.yaml"
PROFILES = {
    BASE: ((100, 800, 1000), 800),
    "ice-base.dict.yaml": ((750, 2400, 3000), 4000),
    "duoyin.dict.yaml": ((1, 1, 1), 260),
    "diming.dict.yaml": ((80, 90, 100), 250),
    "mingren.dict.yaml": ((90, 70, 100), 320),
    "yiren.dict.yaml": ((100, 80, 100), 350),
    "essay.txt": ((400, 1050, 2000), 1800),
    "THUOCL_IT.txt": ((10, 10, 10), 800),
}
ANNOTATIONS = ("luna_pinyin.dict.yaml", "ice-ext.dict.yaml")
OTHER_FREQUENCIES = ("ice-base.dict.yaml", "essay.txt", "THUOCL_IT.txt")
MIXED = ("mixed.dict.yaml", "ice-cn_en.txt", "THUOCL_IT.txt")
LENGTHS = (2, 3, 4)
HAN = re.compile("[一-鿿]{2,4}")
DATA = PROCESSED / "dictionary.json"


def held_out():
    return {sentence_key(text) for split in ("dev", "test")
            for group in json.loads((PROCESSED / f"{split}_keys.json").read_text(encoding="utf8")).values()
            for _, text in group}


@lru_cache(None)
def key(reading):
    return syllable(to_normal(reading))


def fields(lines):
    for line in lines:
        if "\t" in line and not line.startswith("#"):
            yield [field.strip() for field in line.split("\t")]


def entries(lines, excluded, source=BASE, convert=str):
    floors, ref = PROFILES[source]
    columns = 2 if source.endswith(".txt") else 3
    for row in fields(lines):
        if len(row) != columns or not row[-1].isdecimal() or not HAN.fullmatch(row[0]):
            continue
        count = int(row[-1])
        if count < floors[len(row[0])-2]:
            continue
        word = convert(row[0])
        if word in excluded or not HAN.fullmatch(word):
            continue
        keys = tuple(map(key, row[1].split())) if len(row) == 3 else ()
        if len(row) == 3 and (len(keys) != len(word) or not all(keys)):
            continue
        freq = count if source == BASE else min(16000, max(140, round(800 * count / ref)))
        yield word, keys, freq


def annotations(wanted, simplify):
    """Only assign explicit readings to frequency-bearing words. An annotation adds no votes."""
    index = defaultdict(set)
    for source in ANNOTATIONS:
        with (RAW / source).open(encoding="utf8") as f:
            for row in fields(f):
                if len(row) < 2 or not HAN.fullmatch(row[0]):
                    continue
                word = simplify(row[0]) if source.startswith("luna") else row[0]
                if word in wanted:
                    seq = tuple(map(key, row[1].split()))
                    if len(seq) == len(word) and all(seq):
                        index[word].add((seq, source))
    return index


def merge(freqs):
    # Keep one maximum per family. Ice incorporates Essay and THUOCL, so these
    # three sources must not boost one another simply through republication.
    wan = max((n for src, n in freqs.items() if src.endswith(".yaml") and not src.startswith("ice-")), default=0)
    other = max(freqs.get(src, 0) for src in OTHER_FREQUENCIES)
    return max(wan, other) + min(wan, other) // 4


def fuse(cn, excluded):
    valid = {k + w for k, rows in cn.items() if len(k) == 2 for w, _ in rows}
    pairs = defaultdict(dict)
    pending = []
    base = {n: {} for n in LENGTHS}
    stats = Counter()
    simplify = OpenCC("t2s").convert

    def add(word, seq, source, freq):
        if not all(k and k + c in valid for k, c in zip(seq, word)) or len(seq) != len(word):
            stats["invalid_reading"] += 1
            return
        keys = "".join(seq)
        weights = pairs[word, keys]
        if weights:
            stats["merged"] += 1
        weights[source] = max(weights.get(source, 0), freq)
        if source == BASE:
            group = base[len(word)]
            if word not in group or freq > group[word][1]:
                group[word] = (keys, freq)

    for source in PROFILES:
        convert = simplify if source == "essay.txt" else str
        with (RAW / source).open(encoding="utf8") as f:
            for word, seq, freq in entries(f, excluded, source, convert):
                if seq:
                    add(word, seq, source, freq)
                else:
                    pending.append((word, source, freq))
        print(source, len(pairs), "pairs,", len(pending), "awaiting annotation", flush=True)

    wanted = {word for word, _, _ in pending}
    readings = annotations(wanted, simplify)
    for word, keys in pairs:
        if word in wanted:
            readings[word].add((tuple(keys[i:i+2] for i in range(0, len(keys), 2)), None))
    for word, source, freq in pending:
        options = readings.get(word)
        if options:
            variants = sorted({seq for seq, _ in options})
            for seq in variants:
                add(word, seq, source, max(1, freq // len(variants)))
            for name in {name for _, name in options if name}:
                stats[name] += 1
        else:
            add(word, tuple(map(key, lazy_pinyin(word))), source, freq)
    words = [(word, keys, merge(weights), sorted(weights)) for (word, keys), weights in pairs.items()]
    stats["multiple_readings"] = sum(n > 1 for n in Counter(w for w, _ in pairs).values())
    return words, base, stats


def mixed_terms(vocab, en, excluded):
    """The LM can learn a Chinese continuation only after an in-vocabulary English token."""
    terms = defaultdict(set)
    display = {}
    for source in MIXED:
        with (RAW / source).open(encoding="utf8") as f:
            for row in fields(f):
                text = row[0]
                match = re.fullmatch(r"[一-鿿]*([A-Za-z]{2,})[一-鿿]+", text)
                if not match or text.casefold() in excluded:
                    continue
                token = match[1].lower()
                if token in en and token in vocab and all(c in vocab for c in text if not c.isascii()):
                    display.setdefault(text.casefold(), text)
                    terms[text.casefold()].add(source)
    return {display[term]: sorted(sources) for term, sources in sorted(terms.items())}


def frequent_words(excluded):
    # Sample before validating against the runtime index: a missing edge must
    # stay visible as a miss, even if the index changes between releases.
    best = {}
    with (RAW / BASE).open(encoding="utf8") as f:
        for word, keys, freq in entries(f, excluded):
            if len(word) == 2 and (word not in best or freq > best[word][1]):
                best[word] = ("".join(keys), freq)
    order = sorted(best, key=lambda word: (-best[word][1], word))
    return [[best[word][0], word] for word in order[:10000]]


def sample_coverage(base, cn):
    # Keep the original seed, source order and one reading per word for a paired comparison.
    known = {key: {w for w, _ in rows} for key, rows in cn.items()}
    rng = random.Random(393)
    return {f"word{n}": rng.sample([(k, w) for w, (k, freq) in group.items()
                                    if freq >= 500 and w not in known.get(k, ())], 500)
            for n, group in base.items()}


def sample_domains(words, mixed, cn):
    """Disjoint groups of new readings without a direct dictionary edge."""
    counts = Counter(w for w, *_ in words)
    pools = defaultdict(list)
    for word, keys, _, sources in words:
        if BASE in sources or any(word == w for w, _ in cn.get(keys, ())):
            continue
        if counts[word] > 1:
            group = "polyphonic"
        elif "THUOCL_IT.txt" in sources:
            group = "tech"
        elif "diming.dict.yaml" in sources:
            group = "place"
        elif "mingren.dict.yaml" in sources or "yiren.dict.yaml" in sources:
            group = "name"
        else:
            group = "basic"
        pools[group].append((keys, word))
    pools["mixed"] = [(keys, term) for term in mixed if (keys := encode(term))]
    rng = random.Random(926)
    return {name: rng.sample(sorted(pool), 300) for name, pool in sorted(pools.items())}


def save(path, obj):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(obj, ensure_ascii=False, separators=(",", ":")), encoding="utf8")
    tmp.replace(path)


def source_digests():
    sources = json.loads(SOURCES.read_text(encoding="utf8"))
    return {s: verify(RAW / s, s, sources[s], False)
            for s in sorted(set(PROFILES) | set(ANNOTATIONS) | set(MIXED))}


def load_dictionary():
    report = json.loads((REPORTS / "dictionary.json").read_text(encoding="utf8"))
    data = DATA.read_bytes()
    if report["sources"] != source_digests() or hashlib.sha256(data).hexdigest() != report["sha256"]:
        raise ValueError("Dictionary inputs changed. Run python -m training.corpus.dictionaries again")
    parsed = json.loads(data)
    excluded = held_out()
    if (any(w in excluded for w, *_ in parsed["words"])
            or any(w.casefold() in excluded for w in parsed["mixed"])):
        raise ValueError("Held-out word in dictionary. Run python -m training.corpus.dictionaries again")
    return parsed, report


def prepare():
    ensure_directories()
    digests = source_digests()
    lex = json.loads((PROCESSED / "lexicon.json").read_text(encoding="utf8"))
    vocab = set(json.loads((PROCESSED / "counts.json").read_text(encoding="utf8"))["vocab"])
    excluded = held_out()
    words, base, stats = fuse(lex["cn"], excluded)
    mixed = mixed_terms(vocab, lex["en"], excluded)
    save(DATA, {"words": words, "mixed": mixed})
    save(PROCESSED / "frequent_keys.json", frequent_words(excluded))
    save(PROCESSED / "word_keys.json", sample_coverage(base, lex["cn"]))
    save(PROCESSED / "domain_keys.json", sample_domains(words, mixed, lex["cn"]))
    report = dict(sources=digests, pairs=len(words), mixed=len(mixed), stats=stats,
                  by_source=Counter(s for *_, names in words for s in names),
                  mixed_by_source=Counter(s for names in mixed.values() for s in names))
    with DATA.open("rb") as f:
        report["sha256"] = hashlib.file_digest(f, "sha256").hexdigest()
    save(REPORTS / "dictionary.json", report)
    print(len(words), "readings,", len(mixed), "mixed terms", stats)


if __name__ == "__main__":
    prepare()
