"""CPU equivalence checks for packing independent training windows."""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import numpy as np
import torch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.sentence import packed
from training.sentence.sequence_data import BOS, BREAK, END, LENGTH, PAD, PAUSE, windows
from training.sentence.transformer import LOG_Z, Transformer


def arrays(rows):
    tokens = np.asarray([tok for row in rows for tok in row], dtype=np.uint16)
    offsets = np.cumsum([0, *map(len, rows)], dtype=np.uint32)
    return tokens, offsets


def pack(rows, width=2 * LENGTH):
    return torch.from_numpy(packed.packs(*arrays(rows), width)).long().unbind()


class Packing(unittest.TestCase):
    def setUp(self):
        self.clauses = [
            [BOS, 8, 9, END],
            [BOS, 10, PAUSE, 11, 12, PAUSE],
            [BOS, 13, BREAK],
            [BOS] + [8 + i % 19 for i in range(2 * LENGTH)] + [END],
            [BOS, 27, 28, 29, END],
        ]
        self.rows = [row for clause in self.clauses for row in windows(clause)]
        with torch.random.fork_rng(devices=[]):
            torch.random.default_generator.manual_seed(761)
            self.net = Transformer(32, 64, 2, 3).cpu()

    def test_order_labels_boundaries_and_position_resets(self):
        for width in (LENGTH, LENGTH + 1, 2 * LENGTH):
            with self.subTest(width=width):
                inputs, labels, pos = pack(self.rows, width)
                valid = labels.ne(PAD)
                self.assertEqual(
                    inputs[valid].tolist(), [t for clause in self.clauses for t in clause[:-1]]
                )
                self.assertEqual(
                    labels[valid].tolist(), [t for clause in self.clauses for t in clause[1:]]
                )
                self.assertEqual(
                    pos[valid].tolist(), [i for row in self.rows for i in range(len(row) - 1)]
                )
                self.assertTrue((inputs[~valid] == PAD).all())
                self.assertTrue((pos[~valid] == 0).all())
                self.assertTrue((pos[:, 0] == 0).all())
                self.assertFalse((valid[:, 1:] & ~valid[:, :-1]).any())

    def test_sampling_keeps_fixed_batch_and_synthetic_share(self):
        pools = [
            SimpleNamespace(size=size, examples=size * 2)
            for size in (18893, 576826, 1084306, 84616, 17700)
        ]
        self.assertEqual(packed.schedule(pools, 96, "reference"), [[11, 28, 34, 21, 2]])
        cycle = np.array(packed.schedule(pools, 96, "tempered"))
        self.assertEqual(cycle.shape, (4, 5))
        self.assertTrue(np.all(cycle.sum(axis=1) == 96))
        self.assertTrue(np.all(cycle[:, -1] == 2))
        weight = np.array([p.size for p in pools[:-1]]) ** 0.7
        np.testing.assert_allclose(cycle[:, :-1].sum(0), 376 * weight / weight.sum(), atol=1)
        self.assertEqual(sum(packed.schedule(pools, 96, "sentence")[0]), 96)
        with self.assertRaisesRegex(ValueError, "too small"):
            packed.schedule(pools, 4, "tempered")
        with self.assertRaisesRegex(ValueError, "Unknown"):
            packed.schedule(pools, 96, "missing")

    def test_validation_preserves_sources_and_weights_partial_batches_by_tokens(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(packed, "DEVICE", "cpu"):
            path = Path(folder) / "dev.npz"
            tokens, offsets = arrays(self.rows)
            np.savez(path, tokens=tokens, offsets=offsets, source_ends=[1, 2, 3, len(self.rows)])
            sources = packed.validation_sets(path, LENGTH)
            np.savez(path, tokens=tokens, offsets=offsets, source_ends=[1, 1, 3, len(self.rows)])
            with self.assertRaisesRegex(ValueError, "Empty validation"):
                packed.validation_sets(path, LENGTH)
            np.savez(path, tokens=tokens, offsets=offsets, source_ends=[1, 2, 3, 4])
            with self.assertRaisesRegex(ValueError, "source boundaries"):
                packed.validation_sets(path, LENGTH)
        report = packed.evaluate(self.net, sources, batch=2)
        self.assertEqual(report["talk"]["ends"], 1)
        self.assertEqual(report["mdn"]["pauses"], 2)
        self.assertIsNone(report["wiki"]["end_nll"])
        self.assertIsNone(report["wiki"]["pause_nll"])
        self.assertIsNone(report["wiki"]["stop_nll"])
        self.assertEqual(report["dialogue"]["ends"], 2)
        self.assertEqual(report["all"]["tokens"], sum(len(clause) - 1 for clause in self.clauses))
        with torch.no_grad():
            x, y, pos = pack(self.rows, LENGTH)
            logits = self.net(x, positions=pos)
            stats = packed.loss(logits, y)
            boundary = (y == END) | (y == PAUSE)
            probs = logits[boundary].softmax(-1)
            expected = -(probs[:, END] + probs[:, PAUSE]).log().mean()
        self.assertAlmostEqual(report["all"]["stop_nll"], expected.item(), places=4)
        self.assertAlmostEqual(report["all"]["nll"], stats[0].item(), places=4)
        self.assertAlmostEqual(report["all"]["logz_rmse"], stats[1].sqrt().item(), places=4)

    def test_second_stage_checks_vocabulary_seed_and_prediction_count(self):
        with tempfile.TemporaryDirectory() as folder:
            source, dest = [Path(folder) / name for name in ("original.pt", "new.pt")]
            vocab = ["first", "second"]
            state = dict(vocab=vocab, seed=9, net=self.net.state_dict(), history=[{"tokens": 91}])
            torch.save(state, source)
            restored = copy.deepcopy(self.net)
            with torch.no_grad():
                restored.embedding.weight.zero_()
            start = packed.initialize(restored, vocab, source, dest, 13)
            self.assertEqual(start, 91)
            torch.testing.assert_close(restored.embedding.weight, self.net.embedding.weight)
            for words, output, seed in [(vocab[::-1], dest, 13), (vocab, source, 13), (vocab, dest, 9)]:
                with self.assertRaises(ValueError):
                    packed.initialize(restored, words, source, output, seed)
            for patch in [dict(history=[{"tokens": 0}]), dict(cross_layout=True)]:
                torch.save(state | patch, source)
                with self.assertRaises(ValueError):
                    packed.initialize(restored, vocab, source, dest, 13)

    def test_corpus_counts_only_nonpadding_targets(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(packed, "DEVICE", "cpu"):
            path = Path(folder) / "data.npz"
            tokens, offsets = arrays(self.rows)
            np.savez(path, tokens=tokens, offsets=offsets)
            corpus = packed.Corpus(path, LENGTH)
            self.assertEqual(corpus.examples, len(self.rows))
            self.assertEqual(corpus.tokens, sum(len(row) - 1 for row in self.rows))
            self.assertEqual(corpus.tokens, int(corpus.rows[1].ne(PAD).sum()))
            torch.testing.assert_close(corpus.rows.long(), torch.stack(pack(self.rows, LENGTH)))

    def test_checkpoint_validation_requires_matching_token_ids(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(packed, "DEVICE", "cpu"):
            path = Path(folder)
            tokens, offsets = arrays(self.rows)
            np.savez(
                path / "dev.npz", tokens=tokens, offsets=offsets, source_ends=[1, 2, 3, len(self.rows)]
            )
            vocab = [str(i) for i in range(32)]
            state = dict(width=64, layers=2, vocab=vocab, net=self.net.state_dict())
            checkpoint = path / "model.pt"
            torch.save(state, checkpoint)
            (path / "vocab.json").write_text(json.dumps(vocab))
            report = packed.evaluate_checkpoint(path, checkpoint, LENGTH, 2)
            self.assertEqual(report["all"]["ends"], 3)
            (path / "vocab.json").write_text(json.dumps(vocab[::-1]))
            with self.assertRaisesRegex(ValueError, "token IDs"):
                packed.evaluate_checkpoint(path, checkpoint, LENGTH, 2)

    def test_positions_isolate_previous_examples_future_and_padding(self):
        inputs, labels, pos = pack(self.rows)
        with torch.no_grad():
            logits = self.net(inputs, positions=pos)
            altered = inputs.clone()
            # The first token in the second example must see only itself.
            first = len(self.rows[0]) - 1
            altered[0, :first] = 27
            altered[0, first + 1 :] = 28
            changed = self.net(altered, positions=pos)
            torch.testing.assert_close(changed[0, first], logits[0, first])
            altered = inputs.masked_fill(labels.eq(PAD), 29)
            valid = labels.ne(PAD)
            changed = self.net(altered, valid=valid, positions=pos)
            torch.testing.assert_close(changed, logits[valid])

    def test_padding_does_not_affect_loss_or_gradients(self):
        inputs, labels, pos = pack(self.rows)
        valid = labels.ne(PAD)
        logits = self.net(inputs, positions=pos).detach().requires_grad_()
        altered = logits.detach().clone().requires_grad_()
        with torch.no_grad():
            altered[~valid] = 1000
        for raw in (logits, altered):
            values = packed.loss(raw, labels)
            self.assertEqual(int(values[2]), int(valid.sum()))
            (values[0] + 0.025 * values[1]).backward()
            self.assertTrue((raw.grad[~valid] == 0).all())
        torch.testing.assert_close(packed.loss(logits, labels), packed.loss(altered, labels))
        torch.testing.assert_close(logits.grad, altered.grad)

    def test_logits_loss_and_all_parameter_gradients_match_independent_forwards(self):
        independent = copy.deepcopy(self.net)
        reference = torch.cat([independent(torch.tensor([row[:-1]]))[0] for row in self.rows])
        targets = torch.tensor([t for row in self.rows for t in row[1:]])
        z = reference.logsumexp(-1)
        nll = (z - reference.gather(1, targets[:, None]).squeeze(1)).mean()
        error = (z - LOG_Z).square().mean()
        inputs, labels, pos = pack(self.rows)
        logits = self.net(inputs, positions=pos)
        values = packed.loss(logits, labels)
        torch.testing.assert_close(logits[labels.ne(PAD)], reference)
        torch.testing.assert_close(values[0], nll)
        torch.testing.assert_close(values[1], error)
        self.assertEqual(int(values[2]), targets.numel())
        (values[0] + 0.025 * values[1]).backward()
        (nll + 0.025 * error).backward()
        for name, param in self.net.named_parameters():
            with self.subTest(parameter=name):
                self.assertIsNotNone(param.grad)
                torch.testing.assert_close(
                    param.grad, independent.get_parameter(name).grad, atol=2e-6, rtol=1e-4
                )


if __name__ == "__main__":
    unittest.main()
