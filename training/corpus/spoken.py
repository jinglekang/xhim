"""Stream and count cleaned colloquial dialogues from LCCC-base with eval isolation."""

import gzip
import hashlib
import json
import re
from collections import Counter

from training.corpus.language_data import LANGUAGE
from training.corpus.prepare import CC, HAN, SPLIT, sentence_key
from training.paths import PROCESSED, RAW

LCCC = "lccc-base.jsonl.gz"
SPOKEN_COUNTS = LANGUAGE / "spoken_counts.json"
SPACE_AROUND_NON_ASCII = re.compile(r"(?<![A-Za-z0-9])\s+|\s+(?![A-Za-z0-9])")
HAN_RUN = re.compile(r"[一-鿿]+")


def normalize_lccc(text):
    return SPACE_AROUND_NON_ASCII.sub("", CC.convert(text)).strip()


def lccc_turns(path=RAW / LCCC):
    if not path.is_file():
        raise FileNotFoundError(f"Missing raw colloquial corpus: {path}")
    with gzip.open(path, "rt", encoding="utf8") as lines:
        for line in lines:
            turns = json.loads(line)
            if not isinstance(turns, list):
                continue
            for turn in turns:
                if isinstance(turn, str) and turn.strip():
                    cleaned = normalize_lccc(turn)
                    if cleaned:
                        yield cleaned


def build(blocked=None):
    if blocked is None:
        from training.sentence.sequence_data import protected

        blocked = protected()
    data = json.loads((PROCESSED / "dictionary.json").read_bytes())
    dict2 = {w for w, *_ in data["words"] if len(w) == 2}
    dict3 = {w for w, *_ in data["words"] if len(w) == 3}
    chars = Counter()
    words = Counter()
    seen = set()
    total_han = 0
    for turn in lccc_turns():
        for piece in SPLIT.split(turn):
            piece = " ".join(piece.split())
            key = sentence_key(piece)
            if not 2 <= len(key) <= 90 or not HAN.search(key) or key in blocked:
                continue
            sig = hashlib.blake2b(key.encode(), digest_size=12).digest()
            if sig in seen:
                continue
            seen.add(sig)
            for run in HAN_RUN.findall(piece):
                n = len(run)
                total_han += n
                chars.update(run)
                for i in range(n - 1):
                    w2 = run[i : i + 2]
                    if w2 in dict2:
                        words[w2] += 1
                    if i + 2 < n:
                        w3 = run[i : i + 3]
                        if w3 in dict3:
                            words[w3] += 1
    payload = {
        "total_han": total_han,
        "unique_clauses": len(seen),
        "chars": dict(chars),
        "words": {w: c for w, c in words.items() if c >= 20},
    }
    SPOKEN_COUNTS.parent.mkdir(parents=True, exist_ok=True)
    counts_tmp = SPOKEN_COUNTS.with_suffix(".tmp")
    try:
        counts_tmp.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf8")
        counts_tmp.replace(SPOKEN_COUNTS)
    finally:
        counts_tmp.unlink(missing_ok=True)
    print(
        f"Spoken LCCC counts: total_han={total_han}, unique_clauses={len(seen)}, "
        f"chars={len(chars)}, words={len(payload['words'])}",
        flush=True,
    )
    return payload


if __name__ == "__main__":
    build()
