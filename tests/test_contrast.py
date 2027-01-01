"""Synthetic same-spelling competition, independent of real user's inputs."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import torch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from training.sentence.contrast import accumulate, adapt, objective, pack
from training.sentence.rescore import load, sequence
from training.sentence.sequence_data import BOS, END, PAD, PAUSE, SPECIAL
from training.sentence.transformer import LOG_Z, Transformer


class CompetitionTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.group = Path(tmp.name) / "groups.jsonl"
        self.words = SPECIAL + ["甲", "乙", "丙", "git", "甲乙", "1", "7"]
        self.ids = {word: i for i, word in enumerate(self.words)}

    def groups(self, *samples):
        lines = []
        for keys, ctx, target, options in samples:
            rows = [[text, 2.5 + i, 1, 2] for i, text in enumerate(options)]
            lines.append(json.dumps([keys, ctx, target, rows], ensure_ascii=False))
        self.group.write_text("\n".join(lines), encoding="utf8")
        return [self.group]

    def test_pairing_context_and_padding(self):
        groups = self.groups(
            ("yigit", "丙，", "乙Git", ["乙Git", "甲git", "丁git", "甲git"]),
            ("dk", "", "丁", ["甲"]),
            ("yi", "", "乙", ["丁", "乙"]),
        )
        batch, start, _ = pack(groups, self.ids)
        self.assertEqual(start.tolist(), [[2, 2, 0, 0]])
        self.assertEqual(batch[0, 0, :5].tolist(), [BOS, 10, PAUSE, 9, 11])
        self.assertEqual(batch[0, 1, :5].tolist(), [BOS, 10, PAUSE, 8, 11])
        self.assertFalse(batch[0, 2:].any())

    def test_holdout_is_target_only_and_duplicate_files_do_not_reweight(self):
        # SHA-256 starts at 51 for 甲 and 52 for 甲171 (UTF-8).
        groups = self.groups(
            ("jx", "", "甲", ["乙", "甲"]),
            ("jx", "丙", "甲", ["乙", "甲"]),
            ("jx171", "丙", "甲171", ["乙", "甲171"]),
        )
        batch, starts, _ = pack(groups * 2, self.ids)
        self.assertEqual(starts.tolist(), [[1, 1, 0, 0]])
        self.assertEqual(batch[0, 0, :6].tolist(), [BOS, 10, 8, 13, 14, 13])

    def test_cross_layout_keeps_top_competitors_and_longest_match_word(self):
        groups = self.groups(
            (
                "yigit",
                "",
                "乙Git",
                ["乙Git", "丁", "丙Git", "丙Git", "甲Git", "甲乙", "丙甲", "乙Git", "甲丙甲"],
            ),
        )
        batch, offsets, _ = pack(groups, self.ids)
        self.assertEqual(offsets.tolist(), [[0, 0, 0, 0]])
        self.assertEqual(
            batch[0, :, :3].tolist(),
            [
                [BOS, 9, 11],
                [BOS, 10, 11],
                [BOS, 8, 11],
                [BOS, 12, PAD],
            ],
        )

    def test_unreachable_target_is_never_injected(self):
        for choices in [["甲"], ["甲"] * 24 + ["乙"]]:
            files = self.groups(("yi", "", "乙", choices))
            rows, _, _ = pack(files, self.ids)
            self.assertEqual(len(rows), 0)

    def test_costs_follow_exact_target_and_unique_paths_only(self):
        groups = self.groups(
            ("yigit", "", "乙Git", ["乙git", "丙Git", "甲Git", "乙Git", "甲git", "甲乙"])
        )
        rows, _, costs = pack(groups, self.ids, width=8)
        self.assertEqual(costs[0].tolist(), [0, -3, -2, -1, 1, 2, 0, 0])
        self.assertFalse(rows[:, 6:].any())
        for width, cutoff in [(1, 24), (13, 12), (10, 33)]:
            with self.assertRaises(ValueError):
                pack(groups, self.ids, width=width, pool_size=cutoff)
        outside = self.groups(("yi", "", "乙", ["甲"] * 24 + ["乙"]))
        extended, _, costs = pack(outside, self.ids, 12, pool_size=32)
        self.assertEqual(extended.shape[:2], (1, 12))
        self.assertEqual(costs[0, 1].item(), -24)
        self.groups(("yi", "", "乙", ["甲", "乙"]))
        self.group.write_text(self.group.read_text(encoding="utf8").replace("2.5", "NaN"),
                              encoding="utf8")
        with self.assertRaisesRegex(ValueError, "Non-finite"):
            pack([self.group], self.ids)

    def test_each_hypothesis_uses_its_own_window_and_causal_target(self):
        context = "乙" * 16 + "，"
        texts = ["甲" * 30, "乙" * 32, "丙Git"]
        # Repeated paths for the same spelling share one candidate.
        groups = self.groups(
            ("x", context, texts[0], [texts[1], texts[1], texts[2], texts[0]])
        )
        batch, start, costs = pack(groups, self.ids)
        self.assertEqual(start.tolist(), [[1, 0, 13, 0]])
        self.assertFalse(batch[0, -1].any())
        with torch.random.fork_rng(devices=[]):
            torch.manual_seed(224)
            model = Transformer(len(self.ids), 64, 1, expansion=3)
            scales = torch.tensor([0.49, 0.51, 0.25], requires_grad=True)
            loss, mmi, _ = objective(model, batch.long(), start, (costs, scales))
            compact = objective(model, batch[:, :3].long(), start[:, :3], (costs[:, :3], scales))
            torch.testing.assert_close(loss, compact[0])
            scores = []
            with torch.no_grad():
                for j, text in enumerate(texts):
                    tokens, offset = sequence(self.ids, text, context)
                    self.assertEqual(batch[0, j, : len(tokens)].tolist(), tokens)
                    logits = model(torch.tensor([tokens]))[0] - LOG_Z
                    content = logits[offset:-1].gather(
                        1, torch.tensor(tokens[offset + 1 :])[:, None]
                    )
                    end = torch.logsumexp(logits[-1, END : PAUSE + 1], 0)
                    scores.append(
                        -0.5 * costs[0, j] + 0.49 * content.sum()
                        + 0.51 * end - 0.25 * len(content)
                    )
            torch.testing.assert_close(mmi, -torch.stack(scores).log_softmax(0)[0])
            loss.backward()
            self.assertTrue(torch.isfinite(scales.grad).all())
            self.assertGreater(scales.grad.norm().item(), 0)
            self.assertTrue(torch.isfinite(model.embedding.weight.grad).all())

    def test_microbatches_match_full_gradient_with_unequal_lengths_and_padding(self):
        groups = self.groups(
            ("yi", "", "乙", ["甲", "乙"]),
            ("yigit", "丙，", "乙Git", ["甲Git", "乙Git", "丙乙", "乙git"]),
            ("jx171", "乙", "甲171", ["甲171", "丙乙", "乙"]),
        )
        rows, offsets, costs = pack(groups, self.ids, 4)
        repeats = torch.tensor([0] * 16 + [1, 2] * 8)
        rows, offsets, costs = (a[repeats] for a in (rows.long(), offsets, costs))
        with torch.random.fork_rng(devices=[]):
            torch.manual_seed(1203)
            net = Transformer(len(self.ids), 64, 1, expansion=3)
        scales = torch.tensor([0.49, 0.51, 0.25], requires_grad=True)
        prior = costs, scales
        params = list(net.parameters()) + [scales]
        expected = torch.autograd.grad(objective(net, rows, offsets, prior)[0], params)
        for width in (16, 11):
            net.zero_grad(set_to_none=True)
            scales.grad = None
            accumulate(net, rows, offsets, prior, width)
            for param, grad in zip(params, expected, strict=True):
                torch.testing.assert_close(param.grad, grad, atol=2e-6, rtol=2e-5)
        with self.assertRaisesRegex(ValueError, "Microbatch"):
            accumulate(net, rows, offsets, prior, 0)

    def test_intermediate_checkpoint_cannot_overwrite_source(self):
        with tempfile.TemporaryDirectory() as folder:
            source, dest = (Path(folder) / s for s in ("model-step10.pt", "model.pt"))
            for step, why in [(0, "Snapshots"), (20, "Snapshots"), (10, "separate output")]:
                with self.subTest(step=step), self.assertRaisesRegex(ValueError, why):
                    adapt([], 20, 2, 42, checkpoint=source, output=dest, save_steps=[step])

    def test_cpu_cli_writes_expansion_and_keeps_pretrained_checkpoint(self):
        self.groups(*[("bk", "甲" * n, "丙", ["乙甲", "丙"]) for n in range(8)])
        source = self.group.with_name("pretrained.pt")
        output = self.group.parent / "mmi" / "cross.pt"
        with torch.random.fork_rng(devices=[]):
            model = Transformer(len(self.ids), 64, 1, expansion=3)
        torch.save(dict(vocab=self.words, width=64, layers=1, net=model.state_dict()), source)
        original = source.read_bytes()
        run = subprocess.run(
            [
                sys.executable,
                "-m",
                "training.sentence.contrast",
                "--save-steps",
                "1",
                "--candidates",
                "8",
                "--groups",
                str(self.group),
                "--checkpoint",
                str(source),
                "--output",
                str(output),
                "--steps",
                "2",
                "--batch",
                "4",
                "--microbatch",
                "2",
            ],
            cwd=ROOT,
            env=dict(os.environ, CUDA_VISIBLE_DEVICES="-1"),
            capture_output=True,
            text=True,
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(original, source.read_bytes())
        saved = torch.load(output, map_location="cpu", weights_only=True)
        self.assertEqual(saved["expansion"], 3)
        self.assertEqual(saved["candidates"], 8)
        interim = torch.load(output.with_stem("cross-step1"), map_location="cpu", weights_only=True)
        self.assertEqual((interim["steps"], interim["schedule_steps"]), (1, 2))
        self.assertEqual(interim["history"], saved["history"][:2])
        self.assertEqual((saved["batch"], saved["microbatch"]), (4, 2))
        self.assertEqual(saved["history"][-1]["weights"][0], 0.5)
        self.assertEqual(saved["history"][-1]["step"], 2)
        self.assertFalse(list(output.parent.glob("*.tmp")))
        load(output)
