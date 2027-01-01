"""Calibrate the deployment index using only training counts and verified readings."""
import json
import math

import numpy as np

from training.corpus.dictionaries import (
    BASE, OTHER_FREQUENCIES, PROFILES, fields, held_out, key, load_dictionary,
)
from training.corpus.language_data import LANGUAGE, WIKI
from training.corpus.spoken import SPOKEN_COUNTS
from training.deployment.english_neighbors import enrich
from training.paths import PROCESSED, RAW, REPORTS
from training.recall.grams import ROW, lookup_counts
from training.recall.rank import learned_endings

MIN_FREQUENCY = 1500
WORD_LIMIT = 8  # Lexicon::chinese_edges
SPOKEN_ALPHA = 0.05
MIN_SPOKEN_NEW = 8.0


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


def calibrate_spoken(cn, words, spoken, english, endings):
    """Apply a mass-preserving spoken blend to primary chars and attested words."""
    total_han = spoken["total_han"]
    spoken_chars = spoken["chars"]
    spoken_words = spoken["words"]
    if total_han <= 0 or not spoken_chars:
        raise ValueError("Empty spoken counts. Re-run python -m training.corpus.spoken")

    # Apply unigram spoken evidence only to each character's primary reading so
    # rare secondary readings (e.g. 咱 under za) are never inflated.
    primary = {}
    for code, rows in cn.items():
        if len(code) != 2:
            continue
        for ch, cost in rows:
            prev = primary.get(ch)
            if prev is None or cost < prev[1]:
                primary[ch] = (code, cost)
    total_old = sum(65e6 * math.exp(-cost) for _, cost in primary.values())
    if total_old <= 0:
        return
    scale = SPOKEN_ALPHA * total_old / total_han

    for code, rows in cn.items():
        if len(code) != 2:
            continue
        changed = False
        for row in rows:
            ch, cost = row
            if primary.get(ch, (None,))[0] != code:
                continue
            old_n = 65e6 * math.exp(-cost)
            new_n = (1.0 - SPOKEN_ALPHA) * old_n + spoken_chars.get(ch, 0) * scale
            new_cost = round(math.log(65e6 / max(new_n, 0.01)), 3)
            if new_cost != cost:
                row[1] = new_cost
                changed = True
        if changed:
            rows.sort(key=lambda row: row[1])

    eligible = []
    word_totals = {}
    for word, keys, freq, sources in words:
        if len(word) not in (2, 3) or keys in english:
            continue
        if BASE not in sources and len(sources) < 2:
            continue
        if spoken_words.get(word, 0) <= 0:
            continue
        eligible.append((word, keys, freq))
        word_totals[word] = word_totals.get(word, 0) + max(freq, 1)

    updates = {}
    for word, keys, freq in eligible:
        share = max(freq, 1) / word_totals[word]
        spoken_n = spoken_words[word] * scale * share
        existing = cn.get(keys, ())
        matched = next((row for row in existing if row[0] == word), None)
        if matched is not None:
            old_n = 65e6 * math.exp(-matched[1])
            new_n = (1.0 - SPOKEN_ALPHA) * old_n + spoken_n
            new_cost = round(math.log(65e6 / max(new_n, 0.01)), 3)
            if new_cost < matched[1]:
                updates.setdefault(keys, {})[word] = new_cost
        elif (spoken_n >= MIN_SPOKEN_NEW and len(existing) < WORD_LIMIT
              and word[-1] not in endings):
            updates.setdefault(keys, {})[word] = round(math.log(65e6 / spoken_n), 3)

    for keys, costs in updates.items():
        rows = cn.setdefault(keys, [])
        for row in rows:
            row[1] = min(row[1], costs.pop(row[0], row[1]))
        extra = sorted(costs.items(), key=lambda pair: pair[1])
        rows.extend([w, cost] for w, cost in extra[:WORD_LIMIT-len(rows)])
        rows.sort(key=lambda row: row[1])


def index_phrases(cn, source, corroboration, words, excluded):
    """Keep attested long expressions and repetitions with verified readings."""
    # Most entries in this range have the same default count. Require a
    # second attestation of the text instead of treating that count as usage.
    # A single input clause supports up to 64 keys.
    attested = set()
    repeated_readings = {}
    missing = {}
    for row in fields(corroboration):
        if len(row) != 3 or not row[-1].isdecimal() or int(row[-1]) == 0:
            continue
        text, reading, _ = row
        if 5 <= len(text) <= 32:
            attested.add(text)
        elif len(text) == 2 and text[0] == text[1] and int(row[-1]) >= PROFILES["ice-base.dict.yaml"][0][0]:
            seq = tuple(map(key, reading.split()))
            if len(seq) == 2 and seq[0] and seq[0] == seq[1]:
                repeated_readings.setdefault(text, set()).add(seq[0])
    # A four-character repetition also has independent evidence when its
    # underlying word is known with the same reading. Require the complete
    # expression to occur in the source; never synthesize new repetitions.
    pairs = {(w, code) for w, code, *_ in words if len(w) == 2}
    for row in fields(source):
        if len(row) != 3 or row[0] in excluded:
            continue
        text, reading, count = row
        repeated = len(text) == 4 and text[:2] == text[2:]
        if not repeated and text not in attested and text not in repeated_readings:
            continue
        if not count.isdecimal() or int(count) == 0 or not all("一" <= c <= "鿿" for c in text):
            continue
        seq = [key(s) for s in reading.split()]
        if len(seq) != len(text) or not all(seq):
            continue
        if text in repeated_readings:
            # Fill uncovered AA readings only. Both dictionaries must attest
            # the repetition and the single must exist under that same code.
            if int(count) >= PROFILES[BASE][0][0] and seq[0] == seq[1]:
                for single in repeated_readings[text] | {seq[0]}:
                    if single * 2 not in cn and text[0] in dict(cn.get(single, ())):
                        group = missing.setdefault(single * 2, {})
                        group[text] = max(group.get(text, 0), int(count))
            continue
        code = "".join(seq)
        if repeated and (code[:4] != code[4:] or (text[:2], code[:4]) not in pairs):
            continue
        entries = cn.setdefault(code, [])
        if len(entries) < WORD_LIMIT and not any(w == text for w, _ in entries):
            entries.append([text, round(math.log(65e6 / int(count)), 3)])
            entries.sort(key=lambda item: item[1])
    for code, group in sorted(missing.items()):
        ranked = sorted(group.items(), key=lambda entry: (-entry[1], entry[0]))
        cn[code] = [[word, round(math.log(65e6 / n), 3)] for word, n in ranked[:WORD_LIMIT]]


def lexical_words():
    if not SPOKEN_COUNTS.is_file():
        raise FileNotFoundError(f"Missing {SPOKEN_COUNTS}. Run python -m training.corpus.spoken")
    spoken = json.loads(SPOKEN_COUNTS.read_bytes())
    lex = json.loads((PROCESSED / "lexicon.json").read_bytes())
    data, report = load_dictionary()
    trained = json.loads((REPORTS / "words.json").read_bytes())
    if trained["dictionary_sha256"] != report["sha256"]:
        raise ValueError("Dictionary differs from the word scorer. Re-run python -m training.recall.words")
    words = data["words"]
    with (RAW / BASE).open(encoding="utf8") as source:
        counts = corpus_counts(row for row in words if row[2] >= MIN_FREQUENCY)
        endings = learned_endings()
        augment(lex["cn"], words, counts, source, lex["en"], endings)
        calibrate_spoken(lex["cn"], words, spoken, lex["en"], endings)
    return lex, words


def expand_lexicon(lex, words):
    with (RAW / BASE).open(encoding="utf8") as source, (RAW / "ice-base.dict.yaml").open(encoding="utf8") as other:
        index_phrases(lex["cn"], source, other, words, held_out())
    enrich(lex, [LANGUAGE / f"{name}.txt" for name in sorted(WIKI)],
           [PROCESSED / "mdn.txt", PROCESSED / "talk.txt"])
    return serialize_retrieval(lex)


def serialize_retrieval(lex):
    # Search checks whether a spelling has a reliable Chinese neighbour.
    # Individual context scores and case-restoration tables are not features.
    fields = dict(lex, bridges=sorted(lex["bridges"]), technical={"terms": lex["technical"]["terms"]})
    return json.dumps(fields, ensure_ascii=False, separators=(",", ":")).encode("utf8")


def deployment_lexicon():
    return expand_lexicon(*lexical_words())
