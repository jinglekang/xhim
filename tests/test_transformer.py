"""Small, deterministic checks for the offline causal scoring experiment."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

import torch
from safetensors import safe_open

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.sentence.packed import loss
from training.sentence.rescore import export, load, sequence
from training.sentence.sequence_data import BOS, LENGTH, PAD, PAUSE, SPECIAL
from training.sentence.transformer import Transformer


class CausalTest(unittest.TestCase):
    def setUp(self):
        self.vocab = SPECIAL + ["甲", "乙", "github"]
        self.ids = {v: i for i, v in enumerate(self.vocab)}
        with torch.random.fork_rng(devices=[]):
            torch.manual_seed(123)
            self.net = Transformer(len(self.ids), 64, 1)

    def test_future_tokens_and_padding_do_not_change_scored_prefix(self):
        pair = torch.tensor([[BOS, 8, 9], [BOS, 8, 8]])
        logits = self.net(pair)
        torch.testing.assert_close(logits[0, :2], logits[1, :2])
        padded = torch.nn.functional.pad(pair, (0, 3), value=PAD)
        torch.testing.assert_close(
            loss(self.net(pair[:, :-1]), pair[:, 1:]), loss(self.net(padded[:, :-1]), padded[:, 1:])
        )

    def test_unknown_context_boundaries_and_truncation(self):
        self.assertEqual(sequence(self.ids, "GitHub乙", "乙。甲，"), ([BOS, 8, PAUSE, 10, 9], 2))
        self.assertEqual(sequence(self.ids, "乙", "甲。"), ([BOS, 9], 0))
        self.assertEqual(sequence(self.ids, "乙"*LENGTH, "甲"), ([BOS]+[9]*(LENGTH-1), 0))

    def test_export_round_trip_and_invalid_weights(self):
        with tempfile.TemporaryDirectory() as d:
            src, dest = Path(d)/"t.pt", Path(d)/"t.safetensors"
            data = dict(width=64, layers=1, vocab=self.vocab, net=self.net.state_dict())
            torch.save(data, src)
            export(src, dest)
            with safe_open(dest, framework="pt") as f:
                self.assertEqual(json.loads(f.metadata()["transformer"])["vocab"], self.vocab)
                for key, w in data["net"].items():
                    if w.ndim != 2 or key == "position":
                        continue
                    values = f.get_tensor("transformer."+key)
                    scale = f.get_tensor("transformer."+key+".scale")
                    self.assertEqual(values.dtype, torch.int8)
                    self.assertTrue(((values*scale[:, None]-w).abs() <= .501*scale[:, None]).all())
            data["net"]["bias"][0] = float("nan")
            torch.save(data, src)
            with self.assertRaises(ValueError):
                load(src, True)
