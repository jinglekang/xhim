"""Synthetic checks for training-only candidate sampling."""
from pathlib import Path
import random
import sys
import tempfile
import unittest

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.sentence.competition_data import (
    HEAD, ambiguity, article_clauses, balanced, clauses, exclude, overlap, pivots, unique,
)
from training.sentence.sequence_data import BOS, BREAK, END, PAUSE, SPECIAL, UNKNOWN
from training.sentence.word_context import index, vocabulary


class CompetitionDataTests(unittest.TestCase):
    def test_homophones_require_supported_function_and_content_readings(self):
        words = list("甲乙丙丁戊己庚辛")
        counts = dict.fromkeys(words, 200)
        counts.update({"丁": 10, "戊": 100000})
        result = pivots(words, [1, 1, 2, 2, 3, 3, 4, 4], "fvfnfavn", counts)
        self.assertEqual(result, {"甲", "乙"})

    def test_distinguish_predicate_object_and_continuation(self):
        words = ["甲乙", "乙", "丁", "丙"]
        tags = "nfvn"
        competing = {"乙", "丁"}
        cases = [
            ([0], ("compound", 0)),
            ([0, 1], ("function-end", 1)),
            ([1, 3], ("function-more", 0)),
            ([0, 1, 2], ("predicate-end", 2)),
            ([0, 2, 3], ("verb-object", 1)),
        ]
        for ids, expected in cases:
            self.assertEqual(ambiguity(ids, words, tags, competing), expected)

    def test_real_pause_requires_complete_whitelisted_utterances(self):
        words, costs, _ = vocabulary({"aa": [["甲", 5]], "bb": [["乙", 3]]})
        catalog = index(words, costs), words, ["f"] * len(words), {"乙"}
        vocab = SPECIAL + ["甲", "乙"]
        a, b = len(SPECIAL), len(SPECIAL)+1
        rows = [[BOS, a, PAUSE, a, b, END], [BOS, a, b, BREAK], [a, b, END],
                [BOS, a, UNKNOWN, b, END], [BOS, b, b, PAUSE]]
        tokens = np.array(sum(rows, []))
        offsets = np.cumsum([0] + [len(row) for row in rows])

        def get(excluded):
            pairs = clauses(tokens, offsets, vocab, catalog, excluded, random.Random(7))
            return {pair for _, pair in pairs}

        self.assertEqual(get(set()), {("甲，", "甲乙"), ("", "乙乙")})
        self.assertEqual(get({"甲", "乙乙"}), set())

    def test_balance_deduplicates_targets_across_strata(self):
        rows = [(1, ("", "甲甲")), (1, ("", "乙乙")),
                (2, ("丙", "乙乙")), (2, ("", "丁丁"))]
        excluded = {"甲甲"}
        result = list(balanced(rows, random.Random(8), 4, excluded))
        self.assertEqual(sorted(row[-1] for row in result), sorted(["乙乙", "丁丁"]))
        self.assertEqual(excluded, {"甲甲", "乙乙", "丁丁"})

    def test_article_tail_rejects_cut_spans_and_preserves_case(self):
        text = "甲"*HEAD + "乙乙乙。甲乙丙，甲Demo丁。甲乙2丁。甲串/甲乙丙。"
        self.assertEqual(list(article_clauses(text)), [
            (False, ("", "甲乙丙")), (True, ("甲乙丙，", "甲Demo丁"))])

    def test_normalized_exclusions_and_previous_training_targets(self):
        denied = set()
        exclude([("", "甲", "乙Demo")], denied)
        rows = [("", "乙demo"), ("", "甲乙DEMO"), ("甲，", "乙Demo丁"),
                ("", "乙demO丁"), ("乙demo，", "丙丁甲")]
        result = list(unique(rows, denied, 10))
        self.assertEqual(result, [("甲，", "乙Demo丁"), ("", "丙丁甲")])
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "train.txt"
            path.write_text("乙 DeMo丁\n甲乙丙\n", encoding="utf8")
            self.assertEqual(overlap(path, {"乙demo丁", "丙丁甲"}), {"乙demo丁"})


if __name__ == "__main__":
    unittest.main()
