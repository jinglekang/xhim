"""Shared paths for the training pipeline, separate from shipped model files."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCES = Path(__file__).with_name("sources.json")
TEST_CASES = ROOT / "tests" / "cases"
MODEL = ROOT / "model"
RAW = ROOT / "data" / "raw"
PROCESSED = ROOT / "data" / "processed"
RETRIEVAL_LEXICON = PROCESSED / "retrieval_lexicon.json"
CHECKPOINTS = ROOT / "data" / "checkpoints"
REPORTS = ROOT / "data" / "reports"


def deployment_size(weights, lexicon, rank):
    total = weights + lexicon + rank
    return (f"{total:,} bytes ({total/1e6:.2f} MB, {total-50_000_000:+,} bytes vs 50 MB target)"
            f" | weights {weights:,}, lexicon {lexicon:,}, ranker {rank:,}")


def ensure_directories():
    for folder in (MODEL, RAW, PROCESSED, CHECKPOINTS, REPORTS):
        folder.mkdir(parents=True, exist_ok=True)
