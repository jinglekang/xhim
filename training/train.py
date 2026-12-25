"""Train a forward or reverse self-normalizing neural 5-gram from random weights."""
import argparse
import json
import math
import time
import numpy as np
import torch
from torch import nn

from paths import CHECKPOINTS, PROCESSED as DATA, REPORTS, ensure_directories

V, D, C = 8192, 384, 4
LOGZ = 9.0
DEVICE = "cuda" if torch.cuda.is_available() else "cpu"

class NeuralLM(nn.Module):
    def __init__(self, dim=D):
        super().__init__()
        self.context = nn.Embedding(C*V, dim)
        self.output = nn.Linear(dim,V)
        nn.init.normal_(self.context.weight,std=0.06)
        nn.init.normal_(self.output.weight,std=0.04)
        nn.init.zeros_(self.output.bias)
        self.register_buffer("offset",torch.arange(C)*V)

    def forward(self,x,y):
        h = self.context(x+self.offset).sum(1).relu()
        logits = self.output(h).float()
        nll = -logits.log_softmax(-1).gather(1,y[:,None])
        # Recover log Z from the gold logit. At inference, only score legal words.
        err = (nll+logits.gather(1,y[:,None])-LOGZ).square()
        return nll.mean(),err.mean()

def save_checkpoint(model,meta,vocab,*,reverse=False):
    ensure_directories()
    target=CHECKPOINTS/("reverse.pt" if reverse else "lm.pt")
    report=REPORTS/("reverse.json" if reverse else "train.json")
    tmp=target.with_suffix(".pt.tmp")
    torch.save({"state_dict":model.state_dict(),"vocab":vocab,"logz":LOGZ},tmp)
    tmp.replace(target)
    report.write_text(json.dumps(meta,indent=2,ensure_ascii=False),encoding="utf8")

def reverse_tokens(tokens):
    # The four zeros separating clauses survive reversal. Keep the leading
    # padding in front of the new first clause.
    if len(tokens) < C or tokens[:C].any():
        raise ValueError("Missing leading context padding")
    return np.concatenate((tokens[:C], tokens[C:][::-1]))


def corpus(names, reverse=False):
    parts=[]
    idx=[]
    n=0
    for name,weight in names:
        arr=np.fromfile(DATA/(name+".bin"),dtype="<u2").astype(np.int32)
        if reverse:
            arr = reverse_tokens(arr)
        parts.append(arr)
        pos=np.flatnonzero(arr).astype(np.int32)+n
        idx.extend([pos]*weight)
        n+=len(arr)
    return (torch.from_numpy(np.concatenate(parts)).to(DEVICE),
            torch.from_numpy(np.concatenate(idx)).to(DEVICE))

def train(args):
    torch.manual_seed(942)
    torch.set_num_threads(6)
    model=NeuralLM(256 if args.reverse else D).to(DEVICE)
    nparam=sum(p.numel() for p in model.parameters())
    vocab=json.loads((DATA/"counts.json").read_text(encoding="utf8"))["vocab"]
    assert len(vocab)==V
    tokens,indices=corpus([("talk",8),("mdn",3),("wiki",1),("extra",2)], args.reverse)
    dev,valid=corpus([("dev",1)], args.reverse)
    valid=valid[torch.randperm(len(valid),device=DEVICE)[:32768]]
    prev=torch.arange(-C,0,device=DEVICE)
    opt=torch.optim.AdamW(model.parameters(),lr=0.005,fused=DEVICE=="cuda",weight_decay=0.01)
    meta={"device":torch.cuda.get_device_name() if DEVICE=="cuda" else "cpu",
          "torch":torch.__version__,"parameters":nparam,"train_pool":len(indices),
          "batch":args.batch,"seed":942,"history":[]}
    print(meta,flush=True)
    def forward(src,pos):
        with torch.autocast(device_type=DEVICE,enabled=DEVICE=="cuda",dtype=torch.bfloat16):
            return model(src[pos[:,None]+prev],src[pos].long())
    @torch.no_grad()
    def evaluate(step):
        ce,e=torch.stack([torch.stack(forward(dev,i)) for i in valid.split(4096)]).mean(0).tolist()
        info={"step":step,"dev_nll":round(ce,5),"dev_logz_rmse":round(e**.5,5),
              "seconds":round(time.perf_counter()-start,2)}
        print(info,flush=True)
        meta["history"].append(info)
    start=time.perf_counter()
    evaluate(0)
    order=indices[torch.randperm(len(indices),device=DEVICE)]
    cursor=0
    for step in range(1,args.steps+1):
        if cursor+args.batch>len(order):
            cursor=0
            order=indices[torch.randperm(len(indices),device=DEVICE)]
        pos=order[cursor:cursor+args.batch]
        cursor+=args.batch
        lr=0.006*min(1,step/190)*(0.55+0.45*math.cos(math.pi*step/args.steps))
        opt.param_groups[0]["lr"]=lr
        opt.zero_grad(set_to_none=True)
        nll,reg=forward(tokens,pos)
        loss=nll+0.08*reg
        loss.backward()
        opt.step()
        if step in (50,250) or step%500==0 or step==args.steps:
            evaluate(step)
            if not math.isfinite(meta["history"][-1]["dev_nll"]):
                raise ValueError("Diverged")
        if step==1500 or step%3000==0 or step==args.steps:
            save_checkpoint(model,meta,vocab,reverse=args.reverse)

if __name__=="__main__":
    ap=argparse.ArgumentParser()
    ap.add_argument("--steps",type=int,default=10000)
    ap.add_argument("--batch",type=int,default=6144)
    ap.add_argument("--reverse",action="store_true",help="Train the right-to-left candidate scorer")
    train(ap.parse_args())
