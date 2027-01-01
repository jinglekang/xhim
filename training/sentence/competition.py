"""Mine text alternatives from the same decoder and spelling paths used at runtime."""
import argparse
import hashlib
import json
from pathlib import Path
import random
import re
import subprocess
import tempfile

from training.corpus.flypy import encode
from training.corpus.language_data import LANGUAGE
from training.corpus.prepare import sentence_key
from training.paths import PROCESSED, ROOT
from training.sentence.sequence_data import protected

GROUPS = PROCESSED / "competition.jsonl"
MIX = re.compile("[A-Za-z]")


def sample(seed=2153, factor=1):
    rng = random.Random(seed)
    excluded = protected()
    inputs = []
    for name, mixed, quota in [("talk", False, 8500), ("dialogue", False, 9000),
                               ("wiki", False, 13000), ("mdn", False, 5000),
                               ("mdn", True, 8000), ("wiki", True, 5000),
                               ("extra", True, 2000)]:
        root = LANGUAGE if name == "dialogue" else PROCESSED
        # Uniform sampling by source. Never consult ranks or errors on evaluation data.
        candidates = []
        with (root / f"{name}.txt").open(encoding="utf8") as lines:
            for piece in lines:
                if bool(MIX.search(piece)) != mixed:
                    continue
                if re.search(r"\d|[a-zA-Z] [a-zA-Z]", piece):
                    continue
                text = "".join(piece.split())
                if 3 <= len(text) <= (24 if mixed else 15):
                    candidates.append(text)
        rng.shuffle(candidates)
        accepted = 0
        for text in candidates:
            context = ""
            if len(text) >= 6 and not mixed and rng.random() < .18:
                split = rng.randint(1, len(text)-3)
                context, text = text[:split], text[split:]
            if sentence_key(text) in excluded:
                continue
            code = encode(text)
            if not code or not 4 <= len(code) <= 48:
                continue
            excluded.add(sentence_key(text))
            inputs.append((code, context, text))
            accepted += 1
            if accepted >= int(quota*factor):
                break
        print(name, "mixed" if mixed else "han", accepted, flush=True)
    rng.shuffle(inputs)
    return inputs


def allowed(context, goal, excluded):
    return all(sentence_key(s) not in excluded for s in (goal, context, context + goal) if s)


def filter_groups(source, dest):
    blocked = protected()
    seen = set()
    digest = hashlib.sha256()
    total = kept = 0
    with source.open("rb") as data, dest.open("xb") as out:
        for raw in data:
            keys, ctx, goal, rows = json.loads(raw)
            total += 1
            key = (keys, ctx, goal)
            if key in seen or not allowed(ctx, goal, blocked):
                continue
            seen.add(key)
            if not rows or len({c[0] for c in rows}) != len(rows):
                raise ValueError("Invalid candidate pool")
            kept += 1
            digest.update(raw)
            out.write(raw)
    print(json.dumps(dict(total=total, kept=kept, sha256=digest.hexdigest())))


def mine(inputs, output, program=None):
    path = output.with_suffix(".samples.json")
    path.write_text(json.dumps(inputs, ensure_ascii=False), encoding="utf8")
    cmd = [program] if program else ["cargo", "xhim"]
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        raw, groups = Path(scratch) / "raw.jsonl", Path(scratch) / "filtered.jsonl"
        subprocess.run([*cmd, "mine-recall", path, raw],
                       cwd=ROOT, check=True)
        filter_groups(raw, groups)
        groups.replace(output)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--output", type=Path, default=GROUPS)
    cli.add_argument("--program", type=Path)
    args = cli.parse_args()
    from training.sentence.competition_data import supplement

    samples = sample()
    brief, tails = supplement(samples)
    mine(samples + brief + tails, args.output.resolve(), args.program)
