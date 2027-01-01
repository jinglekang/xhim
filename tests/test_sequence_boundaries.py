"""Boundary recovery and causal tokenization on synthetic training material."""

import gzip
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.corpus import spoken
from training.sentence import sequence_data as data


class SpokenCorpus(unittest.TestCase):
    def test_counts_deduplicate_normalized_turns_and_exclude_held_out_clauses(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "dialogue.gz"
            with gzip.open(source, "wt", encoding="utf8") as f:
                for i in range(20):
                    turns = [f"你 好呀{i}", f"你好呀{i}", "再 见", " ", None]
                    f.write(json.dumps(turns) + "\n")
            (root / "dictionary.json").write_text(
                json.dumps({"words": [["你好"], ["你好呀"], ["再见"]]}), encoding="utf8"
            )
            output = root / "language" / "spoken_counts.json"
            with (
                patch.object(spoken, "PROCESSED", root),
                patch.object(spoken, "SPOKEN_COUNTS", output),
                patch.object(spoken, "lccc_turns", return_value=spoken.lccc_turns(source)),
            ):
                counts = spoken.build(blocked={"再见"})
            self.assertEqual(counts["unique_clauses"], 20)
            self.assertEqual(counts["total_han"], 60)
            self.assertEqual(counts["words"], {"你好": 20, "你好呀": 20})
            self.assertEqual(json.loads(output.read_bytes()), counts)


class SequenceBoundaries(unittest.TestCase):
    def setUp(self):
        self.ids = {
            "甲": 8,
            "乙": 9,
            "丙": 10,
            "甲乙": 11,
            "甲乙丙": 12,
            "乙丙": 13,
            "rust": 14,
            "http2": 15,
        }
        self.ids.update({ch: i for i, ch in enumerate(data.ASCII, 16)})

    def test_longest_match_preserves_boundaries_and_fallback(self):
        self.assertEqual(data.encode("甲乙丙乙丙甲", self.ids), [12, 13, 8])
        self.assertEqual(data.encode("甲 乙丙，甲乙。丙", self.ids), [8, 13, 11, 10])
        self.assertEqual(
            data.encode("甲HTTP2乙丙3Rust丁_foo", self.ids),
            [
                8,
                15,
                13,
                self.ids["3"],
                14,
                data.UNKNOWN,
                self.ids["f"],
                self.ids["o"],
                self.ids["o"],
            ],
        )
        chars = {k: v for k, v in self.ids.items() if len(k) == 1}
        self.assertEqual(data.encode("甲乙丙", chars), [8, 9, 10])

    def test_ascii_fallback_keeps_every_digit_and_letter(self):
        for text, tail in [("Qx3Z", "qx3z"), ("HTTP20", "http20"), ("007", "007")]:
            self.assertEqual(data.encode(text, self.ids), [self.ids[c] for c in tail])
        self.assertEqual(
            data.encode("007HTTP2", self.ids),
            [self.ids["0"], self.ids["0"], self.ids["7"], self.ids["http2"]],
        )
        self.assertEqual(data.encode("RustHTTP2", self.ids), [self.ids[c] for c in "rusthttp2"])

    def test_ascii_suffix_has_no_duplicate_unigrams(self):
        han = [chr(0x4E00 + i) for i in range(6136)]
        counts = {"zh": [[ch, 1] for ch in han]}
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            (path / "counts.json").write_text(json.dumps(counts))
            words = path / "words.txt"
            words.write_text(" ".join(f"term{i}" for i in range(2022)), encoding="utf8")
            phrases = ["甲" + chr(0x4E00 + i) for i in range(8192)]
            with (
                patch.object(data, "PROCESSED", path),
                patch.object(data, "frequent_words", return_value=phrases),
                patch.object(data, "training_files", return_value=[words]),
            ):
                chars = data.vocabulary(8192, set())
                mixed = data.vocabulary(16384, set())
        self.assertEqual(chars[:-36], mixed[: 8192 - 36])
        for size, vocab in [(8192, chars), (16384, mixed)]:
            self.assertEqual(len(vocab), size)
            self.assertEqual(len(set(vocab)), size)
            self.assertEqual("".join(vocab[-36:]), data.ASCII)

    def test_cased_words_and_ascii_fallback_keep_original_spelling(self):
        han = [[chr(0x4E00 + i), 1] for i in range(6136)]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            (path / "counts.json").write_text(json.dumps({"zh": han}), encoding="utf8")
            (path / "talk.txt").write_text("甲GitHub\n甲github\n乙GitHub\n", encoding="utf8")
            (path / "mdn.txt").write_text("api API 100% X9\n", encoding="utf8")
            (path / "dialogue.txt").write_text("丙DoNotUse\n", encoding="utf8")
            (path / "extra.txt").write_text("", encoding="utf8")
            (path / "wiki.txt").write_text(" ".join(f"t{i}" for i in range(4100)), encoding="utf8")
            with patch.object(data, "PROCESSED", path), patch.object(data, "LANGUAGE", path):
                vocab = data.vocabulary(8192, {"丙donotuse"}, cased=True)
                wide = data.vocabulary(10240, {"丙donotuse"}, cased=True)
                folded = data.vocabulary(8192, {"丙donotuse"})
                self.assertEqual(wide[:8130], vocab[:-62])
                self.assertEqual(wide[-62:], vocab[-62:])
                self.assertEqual(len(set(wide[6144:-62])), 4034)
                self.assertNotIn("DoNotUse", wide)
                self.assertEqual(folded[6144:6146], ["github", "api"])
                self.assertNotIn("donotuse", folded)
                with self.assertRaisesRegex(ValueError, "single-character"):
                    data.vocabulary(16384, set(), cased=True)
        self.assertEqual(len(set(vocab)), 8192)
        self.assertEqual("".join(vocab[-62:]), data.CASED_ASCII)
        self.assertNotIn("DoNotUse", vocab)
        self.assertNotIn("100", vocab)
        self.assertEqual(vocab[6144], "GitHub")
        ids = {token: i for i, token in enumerate(vocab)}
        for s in ["GitHub", "github", "API", "api", "X9"]:
            self.assertEqual(data.encode(s, ids), [ids[s]])
        for s in ["gIThub", "ZXaX9", "07gITHub", "aPi"]:
            self.assertEqual(data.encode(s, ids), [ids[c] for c in s])
        self.assertFalse(list(data.sequences("API", {"api"}, {"api"}, ids)))

    def test_validation_keeps_real_endings_without_training_or_duplicate_turns(self):
        docs = [
            ("talk", "甲乙，丙丁。", False),
            ("mdn", "甲 API！", False),
            ("wiki", "乙丙", True),
        ]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            (path / "dev.txt").write_text("甲乙\n丙丁\n甲 API\n乙丙\n", encoding="utf8")
            train = path / "train.txt"
            train.write_text("丙甲\n", encoding="utf8")
            with (
                patch.object(data, "PROCESSED", path),
                patch.object(data, "dev_documents", return_value=docs),
                patch.object(
                    data,
                    "conversation_documents",
                    return_value=[(0, ["未留出。"]), (1, ["丙甲，乙丙，丁丁。", "丁丁，丙丙"])],
                ),
                patch.object(data, "is_dev", side_effect=lambda turns: len(turns) > 1),
                patch.object(data, "training_files", return_value=[train]),
            ):
                rows = data.validation_clauses({"乙丙"})
                self.assertEqual(rows["talk"], [("甲乙", data.PAUSE), ("丙丁", data.END)])
                self.assertEqual(rows["mdn"], [("甲 API", data.END)])
                self.assertEqual(rows["wiki"], [("乙丙", data.BREAK)])
                self.assertCountEqual(rows["dialogue"], [("丙丙", data.END), ("丁丁", data.END)])
                (path / "dev.txt").write_text("缺少来源", encoding="utf8")
                with self.assertRaisesRegex(ValueError, "Missing source"):
                    data.validation_clauses(set())

    def test_seen_is_independent_of_unknowns_and_prefix_token_lengths(self):
        allowed = {"甲乙", "丁丁", "戊戊"}
        for ids in (self.ids, {k: v for k, v in self.ids.items() if len(k) == 1}):
            rows = list(
                data.sequences(
                    "甲乙，丁丁。甲乙，戊戊。甲乙，丁丁。", allowed, set(), ids, seen=set()
                )
            )
            self.assertEqual([seq[-1] for seq in rows], [data.PAUSE, data.END, data.END])

    def test_clipped_article_preserves_only_observed_stops(self):
        rows = list(
            data.sequences(
                "甲乙。乙丙，甲乙丙", {"甲乙", "乙丙", "甲乙丙"}, set(), self.ids, truncated=True
            )
        )
        self.assertEqual(
            rows,
            [
                [data.BOS, 11, data.END],
                [data.BOS, 13, data.PAUSE],
                [data.BOS, 13, data.PAUSE, 12, data.BREAK],
            ],
        )
        self.assertEqual(data.boundary("", False), data.END)
        self.assertEqual(data.boundary("，", True), data.PAUSE)
        self.assertEqual(data.boundary("！", True), data.END)

    def test_membership_and_blocked_pairs_cut_history(self):
        allowed = {"甲乙", "乙丙", "甲乙丙"}
        rows = list(
            data.sequences(
                "甲乙，乙丙，丁丁，甲乙丙。甲乙", allowed, {"甲乙乙丙"}, self.ids, consume=True
            )
        )
        self.assertEqual(
            rows, [[data.BOS, 11, data.PAUSE], [data.BOS, 13, data.PAUSE], [data.BOS, 12, data.END]]
        )
        self.assertEqual(allowed, set())

    def test_wiki_uses_only_normalized_training_clauses(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            (path / "wiki.txt").write_text("甲乙\n乙丙\n甲乙丙\n", encoding="utf8")
            docs = [("其他，甲乙！乙丙，甲乙丙", True), ("甲乙丙。", False)]
            with (
                patch.object(data, "PROCESSED", path),
                patch.object(data, "DIR", path),
                patch.object(data, "wiki_docs", return_value=docs),
            ):
                data.write_wiki({"乙丙"}, self.ids)
            with np.load(path / "wiki.npz") as saved:
                self.assertEqual(
                    saved["tokens"].tolist(), [data.BOS, 11, data.END, data.BOS, 12, data.BREAK]
                )
                self.assertEqual(saved["offsets"].tolist(), [0, 3, 6])

    def test_docs_keep_only_the_original_training_shard_and_real_length(self):
        import pyarrow as pa

        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            keys = {}
            for index in range(500):
                key = str(index)
                keys.setdefault(data.document_split("wiki", key), key)
            self.assertEqual(set(keys), {"wiki", "dev", "test"})
            text = "甲" * data.WIKI_HEAD
            source = pa.table(
                {
                    "id": [keys["wiki"], keys["dev"], keys["test"], keys["wiki"]],
                    "text": [text, "乙乙", "丙丙", text + "丁"],
                }
            )
            data.pq.write_table(source, path / "wiki.parquet")
            with patch.object(data, "RAW", path):
                self.assertEqual(list(data.wiki_docs()), [(text, False), (text, True)])

    def test_word_ids_require_evidence_and_stable_ties(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            words = ["乙丙", "甲乙丙", "甲乙", "丁乙", "丙丙", "甲丁"]
            (path / "dictionary.json").write_text(json.dumps({"words": [[w] for w in words]}))
            counts = [
                ("甲", 30),
                ("甲乙", 5),
                ("乙丙", 5),
                ("甲乙丙", 4),
                ("丁乙", 50),
                ("丙丙", 60),
            ]

            def packed(w):
                return sum(ord(c) << (i * 16) for i, c in enumerate(reversed(w)))

            rows = np.array(sorted((packed(w), n) for w, n in counts), dtype=data.ROW)
            for domain in data.DOMAINS:
                rows.tofile(path / f"{domain}.counts")
            with patch.object(data, "PROCESSED", path), patch.object(data, "LANGUAGE", path):
                result = data.frequent_words(set("甲乙丙"), {"丙丙"}, 3)
                self.assertEqual(result, ["甲乙丙", *sorted(["甲乙", "乙丙"])])
                with self.assertRaises(ValueError):
                    data.frequent_words(set("甲乙丙丁"), {"丙丙", "丁乙"}, 4)


if __name__ == "__main__":
    unittest.main()
