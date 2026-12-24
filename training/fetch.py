"""Fetch and verify the archives in training/sources.json before training."""
import argparse
import bz2
import hashlib
import json
from pathlib import Path
import subprocess

from paths import RAW


SOURCES = Path(__file__).with_name("sources.json")
TATOEBA = "cmn_sentences.tsv.bz2"


def verify(path, name, source, new_tatoeba):
    with path.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    # The original MDN snapshot used the branch name as its ZIP root.
    if digest == source["sha256"] or digest == source.get("baseline_sha256"):
        return digest
    if name != TATOEBA:
        raise ValueError(f"Unexpected SHA256 for {name}: {digest}. Expected {source['sha256']}.")
    if not new_tatoeba:
        raise ValueError(
            f"Tatoeba SHA256 differs from {source['snapshot']}: {digest}. "
            "Restore the original archive or accept a new snapshot with --new-tatoeba "
            "(train.ps1: -NewTatoeba)."
        )
    # An updated export must still be a complete Mandarin sentences archive.
    with bz2.open(path, "rt", encoding="utf8") as f:
        count = 0
        for line in f:
            sid, lang, text = line.rstrip("\n").split("\t", 2)
            if not sid.isdecimal() or lang != "cmn" or not text:
                raise ValueError("Invalid Tatoeba Mandarin export")
            count += 1
        if not count:
            raise ValueError("Empty Tatoeba export")
    print(f"Accepted a different Tatoeba snapshot ({count} sentences)")
    return digest


def fetch(directory, new_tatoeba=False):
    sources = json.loads(SOURCES.read_text(encoding="utf8"))
    directory.mkdir(parents=True, exist_ok=True)
    receipt = {}
    for name, source in sources.items():
        dest = directory / name
        cached = dest.is_file()
        if cached:
            digest = verify(dest, name, source, new_tatoeba)
        else:
            tmp = directory / (name + ".part")
            print(f"Downloading {name} from {source['url']}", flush=True)
            try:
                subprocess.run(["curl", "-fLsS", "--retry", "3", "--proto", "=https",
                                source["url"], "-o", str(tmp)], check=True)
                digest = verify(tmp, name, source, new_tatoeba)
                tmp.replace(dest)
            finally:
                tmp.unlink(missing_ok=True)
        print("Cached" if cached else "Downloaded", name, digest, flush=True)
        receipt[name] = {"url": source["url"], "sha256": digest}
    tmp = directory / "sources.json.tmp"
    tmp.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf8")
    tmp.replace(directory / "sources.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--new-tatoeba", action="store_true",
                        help="Accept a newer weekly Tatoeba export for this run")
    fetch(RAW, parser.parse_args().new_tatoeba)
