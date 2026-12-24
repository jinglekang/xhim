"""Train a small listwise reranker against alternatives actually returned by the decoder."""
import json,random,re,subprocess
import torch
from flypy import encode
from paths import MODEL, PROCESSED as DATA, REPORTS, ROOT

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
if __name__=="__main__":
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
    (MODEL/"rank.json").write_text(json.dumps(weights,allow_nan=False)+"\n",encoding="utf8")
    info={"samples":n,"rankable":len(rows),"loss_with_penalty":round(loss.item(),6),"weights":weights}
    (REPORTS/"rank.json").write_text(json.dumps(info,indent=2),encoding="utf8")
    print(info)
