"""The production file must contain both retrieval and the frozen INT8 scorer."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import numpy as np
from safetensors import safe_open
from safetensors.numpy import save_file

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.deployment.export import deploy
from training.deployment import index
from training.deployment.index import serialize_retrieval
from training.recall.collocations import phrases, support


class ReadingTests(unittest.TestCase):
    def test_deployment_requires_spoken_statistics(self):
        with tempfile.TemporaryDirectory() as folder:
            with patch.object(index, "SPOKEN_COUNTS", Path(folder) / "missing.json"):
                with self.assertRaisesRegex(FileNotFoundError, "training.corpus.spoken"):
                    index.lexical_words()
        empty = {"total_han": 0, "chars": {}, "words": {}}
        with self.assertRaisesRegex(ValueError, "training.corpus.spoken"):
            index.calibrate_spoken({}, [], empty, set(), set())

    def test_extension_cannot_supply_a_different_reading(self):
        readings = {}
        lines = ["看着他\tkan zhe ta\t50", "看着他\tkan zhe ta\t40",
                 "看着他呢\tkan zhe ta ne\t90", "看着他吗\tkan zhe ta ma\t120",
                 "看着他\tkan ta\t150"]
        counts = phrases(lines, {"看着他吗"}, readings)
        self.assertEqual(counts, {"看着他": 50, "看着他呢": 90})
        cn = {"ta": [("他", 6.)], "kjvc": [("看着", 8.)]}
        self.assertFalse(support(counts, cn, {"呢"}, {}, {}, readings))
        cn["kjve"] = cn.pop("kjvc")
        result = support(counts, cn, {"呢"}, {}, {}, readings)
        self.assertEqual(result["kjveta"][0][:2], ("看着他", 2))


class DeploymentTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        directory = Path(tmp.name)
        self.lm = directory / "lm.safetensors"
        self.sentence = directory / "sentence.safetensors"
        self.weights = directory / "weights.json"
        self.retrieval = np.arange(4, dtype=np.int8)
        self.embedding = np.asarray([[127, -127], [1, -1]], dtype=np.int8)
        save_file({"search": self.retrieval, "transformer.old": self.retrieval},
                  str(self.lm), metadata={"format": "retrieval", "fusion": "old"})
        self.write_model(self.embedding)
        self.weights.write_text("[0.4,0.5,0.5,-0.15]", encoding="utf8")

    def write_model(self, embedding):
        save_file({"transformer.embedding.weight": embedding}, str(self.sentence),
                  metadata={"transformer": "frozen"})

    def test_replace_only_the_sentence_model(self):
        deploy(self.lm, self.sentence, self.weights)
        with safe_open(self.lm, framework="numpy") as model:
            self.assertEqual(set(model.keys()), {"search", "transformer.embedding.weight"})
            self.assertEqual(model.metadata()["format"], "retrieval")
            self.assertEqual(model.metadata()["transformer"], "frozen")
            self.assertEqual(json.loads(model.metadata()["fusion"]), [0.4, 0.5, 0.5, -0.15])
            np.testing.assert_array_equal(model.get_tensor("search"), self.retrieval, strict=True)
            np.testing.assert_array_equal(model.get_tensor("transformer.embedding.weight"),
                                          self.embedding, strict=True)

    def test_invalid_coefficients_or_precision_leave_last_model_intact(self):
        original = self.lm.read_bytes()
        self.write_model(self.embedding.astype(np.float32))
        with self.assertRaisesRegex(ValueError, "INT8"):
            deploy(self.lm, self.sentence, self.weights)
        self.assertEqual(self.lm.read_bytes(), original)
        self.write_model(self.embedding)
        for weights in ([1, 1, 1], [0, 1, 1, 1], [1, 1, -1, 1], [1, 1, 1, float("nan")]):
            self.weights.write_text(json.dumps(weights), encoding="utf8")
            with self.assertRaisesRegex(ValueError, "coefficients"):
                deploy(self.lm, self.sentence, self.weights)
            self.assertEqual(self.lm.read_bytes(), original)

    def test_retrieval_keeps_spelling_boundaries_without_case_rescoring_tables(self):
        terms = {"git": [10, 1, "Git"]}
        lex = {"technical": {"terms": terms, "clues": {"x": 5}},
               "bridges": {"Git": {"使用_": 3.0}, "ABC": {"_使用": 2.0}}, "cn": {}}
        deployed = json.loads(serialize_retrieval(lex))
        self.assertEqual(deployed, {"technical": {"terms": terms},
                                    "bridges": ["ABC", "Git"], "cn": {}})
        self.assertIn("使用_", lex["bridges"]["Git"])
