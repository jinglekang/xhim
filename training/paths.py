"""Shared paths for the training pipeline, separate from shipped model files."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MODEL = ROOT / "model"
RAW = ROOT / "data" / "raw"
PROCESSED = ROOT / "data" / "processed"
CHECKPOINTS = ROOT / "data" / "checkpoints"
REPORTS = ROOT / "data" / "reports"


def ensure_directories():
    for folder in (MODEL, RAW, PROCESSED, CHECKPOINTS, REPORTS):
        folder.mkdir(parents=True, exist_ok=True)
