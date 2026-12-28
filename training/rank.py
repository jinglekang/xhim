"""Train a small listwise reranker against alternatives actually returned by the decoder."""
import argparse, json, math, random, re, subprocess
from collections import Counter
from flypy import encode
from paths import MODEL, PROCESSED as DATA, REPORTS, ROOT, deployment_size

rng=random.Random(7)
def keys():
    pairs=[]
    for name,cap,mix in [("talk",4100,False),("mdn",4000,True),
                         ("wiki",4000,False),("extra",2300,True),("mdn",2300,False)]:
        samples=[]
        with (DATA/(name+".txt")).open(encoding="utf8") as f:
            for i,row in enumerate(f):
                if i>180000: break
                if re.search(r"\d|[A-Za-z] [A-Za-z]",row): continue
                text=row.strip().replace(" ","")
                if 2<=len(text)<=14 and bool(re.search("[a-zA-Z]",text))==mix:
                    samples.append(text)
        rng.shuffle(samples)
        for text in samples[:cap]:
            k=encode(text)
            if k: pairs.append([k,text])
    (DATA/"pairs.json").write_text(json.dumps(pairs,ensure_ascii=False),encoding="utf8")
    subprocess.run(["cargo","xhim","features"],cwd=ROOT,check=True)
    return len(pairs)

def ending_scores(lines):
    """Log odds of a clause ending, relative to an ordinary Han position."""
    totals, ends = Counter(), Counter()
    for line in lines:
        text = line.strip().replace(" ", "")
        if len(text) < 2:
            continue
        # Exclude isolated characters and initials. The decoder uses this
        # evidence only for a final syllable following Chinese text.
        totals.update(ch for ch in text[1:] if "一" <= ch <= "鿿")
        if "一" <= text[-1] <= "鿿":
            ends[text[-1]] += 1
    prior = math.log((ends.total()+1) / (totals.total()-ends.total()+1))
    result = {}
    for ch, n in totals.items():
        if n >= 24 and ends[ch] >= .9*n:
            odds = math.log((ends[ch]+1) / (n-ends[ch]+1))
            result[ch] = round(min(5., max(0., odds-prior)), 6)
    return result


def learned_endings():
    with (DATA/"talk.txt").open(encoding="utf8") as lines:
        return ending_scores(lines)


def export_rank(weights):
    if len(weights) != 10 or not all(math.isfinite(x) for x in weights):
        raise ValueError("Expected ten finite ranking weights")
    from collocations import learned_contexts
    from dialogue import clause_endings

    endings = learned_endings()
    cn = json.loads((MODEL / "lexicon.json").read_bytes())["cn"]
    with (DATA / "talk.txt").open(encoding="utf8") as lines:
        closers = clause_endings(lines, endings)
    contexts, spoken = learned_contexts(cn, endings, closers)
    rank = {"weights": weights, "endings": endings, "contexts": contexts, "dialogue": spoken}
    data = (json.dumps(rank, ensure_ascii=False, allow_nan=False, separators=(",", ":"))+"\n").encode("utf8")
    size = deployment_size((MODEL / "lm.int8.safetensors").stat().st_size,
                           (MODEL / "lexicon.json").stat().st_size, len(data))
    (MODEL / "rank.json").write_bytes(data)
    print(f"Deployment: {size}")


def train():
    import torch
    n=keys()
    rows=json.loads((DATA/"features.json").read_text())
    torch.set_num_threads(4)
    x=torch.zeros(len(rows),16,10)
    mask=torch.zeros(len(rows),16,dtype=torch.bool)
    for i,candidates in enumerate(rows):
        x[i,:len(candidates)]=torch.tensor(candidates)
        mask[i,:len(candidates)]=True
    # Learn relative scales for LM, dictionary, segmentation, case-insensitive English features.
    init=torch.tensor([.72,.28,0.,1.,3.,1.,-2.,.0,.5,2.])
    reg=torch.tensor([.03,.03,.004,.001,.001,.001,.001,.002,.001,.001])
    w=init.clone().requires_grad_()
    opt=torch.optim.Adam([w],lr=.04)
    for step in range(600):
        logits=(-(x@w)).masked_fill(~mask,-torch.inf)
        loss=-logits.log_softmax(-1)[:,0].mean()+((w-init).square()*reg).sum()
        opt.zero_grad()
        loss.backward()
        opt.step()
        with torch.no_grad():
            w[0].clamp_(.25,1.5)
            w[1].clamp_(.08,.65)
    weights=[round(t,6) for t in w.tolist()]
    info={"samples":n,"rankable":len(rows),"loss_with_penalty":round(loss.item(),6),"weights":weights}
    (REPORTS/"rank.json").write_text(json.dumps(info,indent=2),encoding="utf8")
    print(info)
    return weights


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-only", action="store_true",
                        help="Reuse fitted coefficients from data/reports/rank.json and recompute ending and collocation scores")
    if parser.parse_args().export_only:
        weights = json.loads((REPORTS/"rank.json").read_text(encoding="utf8"))["weights"]
    else:
        weights = train()
    export_rank(weights)
