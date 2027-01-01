"""Synthetic CPU-only checks for the retriever and causal scoring fusion."""

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import torch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.sentence import fusion


def rows(*groups):
    return [json.dumps(row) for row in groups]


class Fusion(unittest.TestCase):
    def setUp(self):
        self.low = [1.0, 4.0, 2.0, 2.0]
        self.high = [1.0, 4.0, 2.0, 6.0]
        self.training = rows(
            [26, "unequal", 2, [self.high, self.low]],
            [51, "unequal", 1, [self.low, self.high, self.high]],
            [33, "missing", 0, [self.high, self.low]],
            [42, "unique", 1, [self.low]],
        )
        self.diagnostic = rows(
            [25, "unequal", 2, [self.high, self.low]],
            [0, "equal", 1, [self.low, self.low]],
            [7, "latin", 1, [self.high, self.low]],
            [3, "missing", 0, [self.low]],
            [5, "missing", 0, []],
            [6, "unique", 1, [self.high]],
        )

    def test_ablation_missing_denominator_and_changes(self):
        report = fusion.run(self.training + self.diagnostic)
        self.assertEqual(report["fit_groups"], 2)
        self.assertEqual(report["weights"]["without_count"], [0.0] * 4)
        self.assertGreater(report["weights"]["fusion"][3], 0.0)
        diag = report["diagnostics"]
        self.assertEqual(diag["all"]["samples"], 6)
        self.assertEqual(diag["all"]["reach_rate"], 4 / 6)
        self.assertEqual(diag["missing"]["retrieval"]["top1"], 0)
        self.assertEqual(diag["unique"]["fusion"]["top1"], 1)
        self.assertEqual(diag["equal"]["fusion"]["top1"], 1)
        self.assertEqual(diag["latin"]["fusion"]["loss"], 1)
        self.assertEqual(diag["unequal"]["fusion"]["gain"], 1)
        self.assertEqual(diag["unequal"]["without_count"]["top1"], 0)
        self.assertEqual(diag["all"]["fusion"], dict(top1=3, rate=0.5, gain=1, loss=1, net=0))

    def test_diagnostic_labels_cannot_change_weights(self):
        alternate = rows([25, "unequal", 1, [[10.0, 10.0, 9.0, 90.0], self.low]])
        self.assertEqual(
            fusion.run(self.training + alternate)["weights"],
            fusion.run(self.training + self.diagnostic)["weights"],
        )
        with self.assertRaises(ValueError):
            fusion.run(self.diagnostic)
        with self.assertRaises(ValueError):
            fusion.run(self.training[2:] + self.diagnostic)

    def test_controls_and_group_offset_invariance(self):
        test = rows([0, "equal", 2, [[1.0, 1.0, 3.0, 2.0], [3.0, 2.0, 1.0, 2.0]]])
        examples = [
            [26 + i, "equal", 2, [[5.0, 6.0, 7.0, 2.0], [1.0, 1.0, 2.0, 2.0]]] for i in range(4)
        ]
        report = fusion.run(rows(*examples) + test)
        stats = report["diagnostics"]["equal"]
        self.assertEqual(stats["retrieval"]["top1"], 0)
        self.assertEqual(stats["language"]["top1"], 1)
        for i, item in enumerate(examples):
            item[-1] = [[v + (i + 1) * 100 for v in candidate] for candidate in item[-1]]
        self.assertEqual(fusion.run(rows(*examples) + test)["weights"], report["weights"])

    def test_reject_invalid_rows(self):
        for group in (
            [52, "equal", 1, [self.low]],
            [0, "unknown", 1, [self.low]],
            [26, "equal", 2, [self.low]],
            [26, "equal", 1, [[1.0, 2.0, 3.0]]],
            [26, "equal", 1, [[1.0, float("nan"), 3.0, 4.0]]],
        ):
            with self.subTest(group=group), self.assertRaises(ValueError):
                list(fusion.read_groups(rows(group)))

    def test_cli_writes_four_raw_floats(self):
        with (
            tempfile.TemporaryDirectory() as folder,
            contextlib.redirect_stdout(io.StringIO()) as out,
        ):
            src, dest = Path(folder) / "train.jsonl", Path(folder) / "weights.json"
            src.write_text("\n".join(self.training + self.diagnostic), encoding="utf8")
            with (
                patch.object(sys, "argv", ["fusion.py", str(src), str(dest)]),
                patch.object(torch, "set_num_threads"),
            ):
                fusion.main()
            weights = json.loads(dest.read_bytes())
            self.assertEqual(len(weights), 4)
            self.assertTrue(all(type(w) is float for w in weights))
            self.assertEqual(weights, json.loads(out.getvalue())["weights"]["fusion"])


if __name__ == "__main__":
    unittest.main()
