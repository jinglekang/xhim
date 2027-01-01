"""Prepare supplementary language data without moving the original split boundaries."""
import json
from concurrent.futures import ProcessPoolExecutor

import pyarrow.parquet as pq

from training.corpus.contexts import conversation_documents, is_dev
from training.corpus.dictionaries import held_out
from training.corpus.prepare import CC, HAN, SPLIT, document_split, sentence_key
from training.paths import PROCESSED, RAW, TEST_CASES

LANGUAGE = PROCESSED / "language"
SHARDS = 6
PARTS = 3
WIKI = [f"wiki-{i}" for i in range(SHARDS * PARTS)]


def save_encoding():
    """Keep input labels stable across both statistical and neural training."""
    from pypinyin.constants import PHRASES_DICT, PINYIN_DICT
    from pypinyin.contrib.tone_convert import to_normal

    from training.corpus.flypy import syllable

    lex = json.loads((PROCESSED / "lexicon.json").read_bytes())
    chars = {chr(i): syllable(to_normal(readings.split(",")[0]))
             for i, readings in PINYIN_DICT.items() if 0x4e00 <= i <= 0x9fff}
    chars = {ch: key for ch, key in chars.items() if key}
    phrases = {}
    for word, readings in PHRASES_DICT.items():
        keys = [syllable(to_normal(row[0])) for row in readings]
        if (len(keys) == len(word) > 1 and all(keys)
                and any(chars.get(ch) != key for ch, key in zip(word, keys))):
            phrases[word] = "".join(keys)
    # Label 0 is padding, 1..60 are characters, 61 covers the long tail.
    groups = {code: "".join(ch for ch, _ in words[:60])
              for code, words in lex["cn"].items() if len(code) == 2}
    english = sorted(lex["en"], key=lambda key: -lex["en"][key][1])[:18000]
    encoding = dict(english=english, chars=chars, phrases=phrases, groups=groups)
    (LANGUAGE / "encoding.json").write_text(json.dumps(encoding, ensure_ascii=False), encoding="utf8")


def protected_text():
    blocked = held_out()
    blocked.update(sentence_key(line) for line in
                   (PROCESSED / "dev.txt").read_text(encoding="utf8").splitlines())
    for path in (TEST_CASES / "daily.json", TEST_CASES / "colloquial.json",
                 PROCESSED / "context_keys.json"):
        for group in json.loads(path.read_text(encoding="utf8")).values():
            blocked.update(sentence_key(row[-1]) for row in group)
    return blocked


def wikipedia(part):
    shard, first = divmod(part, PARTS)
    name = "wiki.parquet" if shard == 1 else f"wiki-{shard}.parquet"
    reader = pq.ParquetFile(RAW / name)
    groups = list(range(first, reader.num_row_groups, PARTS))
    for batch in reader.iter_batches(2048, row_groups=groups, columns=["id", "text"],
                                     use_threads=False):
        for doc in batch.to_pylist():
            if document_split("wiki", doc["id"]) == "wiki":
                yield doc["text"][:6000]


def conversations():
    for _, turns in conversation_documents():
        if not is_dev(turns):
            yield from turns


def prepare(name):
    blocked = protected_text()
    source = conversations() if name == "dialogue" else wikipedia(WIKI.index(name))
    path = LANGUAGE / f"{name}.txt"
    tmp = path.with_suffix(".tmp")
    count = 0
    with tmp.open("w", encoding="utf8", newline="\n") as out:
        for text in source:
            for piece in SPLIT.split(CC.convert(text)):
                norm = "".join(piece.split())
                if 2 <= len(norm) <= 90 and HAN.search(norm) and norm.casefold() not in blocked:
                    out.write(piece.strip() + "\n")
                    count += len(norm)
    tmp.replace(path)
    return count


if __name__ == "__main__":
    LANGUAGE.mkdir(parents=True, exist_ok=True)
    save_encoding()
    with ProcessPoolExecutor(max_workers=8) as pool:
        chat, *wiki = pool.map(prepare, ["dialogue", *WIKI])
    print(f"Supplementary characters: conversation={chat}, encyclopedia={sum(wiki)}")
