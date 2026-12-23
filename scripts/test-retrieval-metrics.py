#!/usr/bin/env python3
"""Known-answer checks of the evaluation math; no core or model dependency."""

import math
import unittest
from pathlib import Path

from script_modules import load_script

evaluation = load_script("evaluation", Path(__file__).with_name("evaluate-retrieval.py"))


class Metrics(unittest.TestCase):
    def test_perfect_and_empty_rankings(self):
        self.assertEqual(
            evaluation.metrics(["a", "b"], {"a": 3, "b": 1}, 2),
            dict(recall=1.0, mrr=1.0, ndcg=1.0, false_positive=None),
        )
        self.assertEqual(
            evaluation.metrics([], {"a": 3}, 10),
            dict(recall=0.0, mrr=0, ndcg=0.0, false_positive=None),
        )

    def test_partial_rank_and_graded_discount(self):
        actual = evaluation.metrics(["irrelevant", "b", "a"], {"a": 3, "b": 1}, 2)
        self.assertEqual(actual["recall"], 0.5)
        self.assertEqual(actual["mrr"], 0.5)
        self.assertAlmostEqual(actual["ndcg"], (1 / math.log2(3)) / (7 + 1 / math.log2(3)))

    def test_no_positive_query_measures_false_candidates_separately(self):
        self.assertEqual(
            evaluation.metrics([], {}, 10),
            dict(recall=None, mrr=None, ndcg=None, false_positive=False),
        )
        self.assertTrue(evaluation.metrics(["x"], {}, 10)["false_positive"])

    def test_frozen_corpus_and_labels_are_independent_and_well_formed(self):
        import json

        root = Path(__file__).resolve().parent.parent / "eval/retrieval"
        corpus = json.loads((root / "corpus.json").read_text())
        queries = json.loads((root / "queries.json").read_text())
        keys = {row["key"] for row in corpus["messages"]}
        self.assertEqual(len(keys), len(corpus["messages"]))
        self.assertEqual(len({q["id"] for q in queries["queries"]}), len(queries["queries"]))
        for query in queries["queries"]:
            self.assertLessEqual(len(query["query"].encode()), 256)
            self.assertTrue(set(query["relevant"]).issubset(keys))
            self.assertTrue(all(grade in (1, 3) for grade in query["relevant"].values()))


if __name__ == "__main__":
    unittest.main()
