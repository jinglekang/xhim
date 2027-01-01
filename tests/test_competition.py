"""Split safeguards and optional Windows CUDA parity."""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import torch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.sentence import competition
from training.sentence.contrast import competitors
from training.sentence.packed import loss
from training.sentence.sequence_data import SPECIAL


class Membership(unittest.TestCase):
    def test_competition_audit_matches_pool_and_training_width(self):
        rivals = [chr(0x4E00 + i) for i in range(31)]
        rivals[10] = "甲乙"
        vocab = SPECIAL + list("甲乙") + [w for w in rivals if len(w) == 1]
        rows = [[word, i] for i, word in enumerate([*rivals, "乙"])]
        for words, expected in [(vocab, 2), (vocab + ["甲乙"], 1)]:
            ids = {w: i for i, w in enumerate(words)}
            self.assertFalse(competitors(ids, "乙", "", rows, 12, 24))
            narrow = competitors(ids, "乙", "", rows, 4, 32)
            self.assertEqual(len(narrow), 4)
            self.assertTrue(all(len(tokens) - start - 1 == 1 for tokens, start, _ in narrow))
            wide = competitors(ids, "乙", "", rows, 12, 32)
            self.assertEqual(len(wide), 12)
            tokens, start, _ = wide[-1]
            self.assertEqual(len(tokens) - start - 1, expected)

    def test_all_splits_checked_before_hashing(self):
        items = [
            ("a", "好", "呀"),
            ("b", "你", "我"),
            ("c", "", "好"),
            ("d", "", "你"),
            ("d", "", "你"),
        ]
        with tempfile.TemporaryDirectory() as folder:
            src, out = [Path(folder) / name for name in ("groups.jsonl", "out.jsonl")]
            lines = [json.dumps([k, ctx, text, [[text, 0, 1, 1]]]) + "\n" for k, ctx, text in items]
            src.write_text("".join(lines), encoding="utf8")
            with patch.object(competition, "protected", return_value={"好", "你我"}):
                competition.filter_groups(src, out)
                self.assertEqual(out.read_text(encoding="utf8"), lines[3])
                with self.assertRaises(FileExistsError):
                    competition.filter_groups(src, out)


@unittest.skipUnless(
    sys.platform == "win32" and torch.cuda.is_available() and torch.cuda.is_bf16_supported(),
    "Requires Windows BF16 CUDA",
)
class Accelerator(unittest.TestCase):
    def test_matches_fp32_normalizer_and_gradient(self):
        from training.sentence.packed_loss import fast_loss

        g = torch.Generator(device="cuda").manual_seed(13)
        for width in (8192, 10240, 16384):
            with self.subTest(vocab=width):
                x = (
                    (torch.randn(8, 32, width, device="cuda", generator=g) * 3)
                    .bfloat16()
                    .requires_grad_()
                )
                labels = torch.randint(width, (8, 32), device="cuda", generator=g)
                labels[:, 26:] = 0
                y = x.detach().clone().requires_grad_()
                objective, values = fast_loss(x, labels)
                ref = loss(y, labels)
                torch.testing.assert_close(values, ref, rtol=2e-6, atol=2e-6)
                (1.5 * objective).backward()
                (1.5 * (ref[0] + 0.025 * ref[1])).backward()
                self.assertLess(
                    (x.grad.float() - y.grad.float()).norm() / y.grad.float().norm(), 0.005
                )
                self.assertTrue(torch.isfinite(x.grad).all())
                self.assertFalse(x.grad[:, 26:].any())
                self.assertFalse(values.requires_grad)


if __name__ == "__main__":
    unittest.main()
