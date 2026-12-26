"""Train a bidirectional recurrent reviewer on aligned, competing Han characters."""
import json

import numpy as np
import torch
from torch import nn
from torch.nn import functional as F

from language_data import LANGUAGE
from recurrent import train

LENGTH = 12
DIM = 64


def alphabet():
    groups = json.loads((LANGUAGE / "encoding.json").read_bytes())["groups"]
    chars = "".join(sorted(set("".join(groups.values()))))
    ids = {c: i+1 for i, c in enumerate(chars)}
    lookup = np.zeros((704, 64), np.int64)
    for code, word in groups.items():
        i = (ord(code[0])-97)*26 + ord(code[1])-96
        lookup[i, 1:len(word)+1] = [ids[c] for c in word]
    return chars, lookup


class Reviewer(nn.Module):
    def __init__(self, lookup, n):
        super().__init__()
        self.n = n
        self.table = nn.Embedding(n+8192, DIM, padding_idx=0)
        self.blocks = nn.GRU(DIM, DIM, bidirectional=True, batch_first=True)
        self.hidden = nn.Linear(2*DIM, 2*DIM)
        self.out = nn.Linear(2*DIM, n)
        self.drop = nn.Dropout(.12)
        nn.init.normal_(self.table.weight, std=.15)
        nn.init.normal_(self.out.weight, std=.032)
        with torch.no_grad():
            self.table.weight[0].fill_(0.)
        self.register_buffer("vocab", torch.from_numpy(lookup))

    def forward(self, codes, labels):
        syllable = codes.clamp_max(703)
        ids = torch.where(codes >= 700, self.n+(codes-700).clamp_max(8191),
                          self.vocab[syllable, labels])
        states = self.blocks(self.table(ids))[0]
        left, right = states.chunk(2, dim=-1)
        # Shift away the target itself in each independent direction.
        context = torch.cat((F.pad(left[:, :-1], (0, 0, 1, 0)),
                             F.pad(right[:, 1:], (0, 0, 0, 1))), -1)
        options = self.vocab[syllable]
        scores = self.out(self.drop(self.hidden(context).relu())).gather(-1, options)
        return scores.float().masked_fill(options == 0, -10000.)


def loss(net, batch):
    codes, labels = batch.unbind(-1)
    logits = net(codes, labels)
    mask = (codes > 0) & (codes < 700) & (labels > 0) & (labels <= 60)
    return F.cross_entropy(logits.flatten(0, 1), (labels*mask).flatten(), ignore_index=0)


if __name__ == "__main__":
    chars, lookup = alphabet()
    phases = [(28000, .005, [220, 96, 72, 68, 24]), (4000, .0009, [70, 60, 250, 70, 30])]
    train("review", lambda: Reviewer(lookup, len(chars)+1), loss, phases,
          seed=844, stride=3, length=LENGTH, warmup=30, floor=.08, decay=.01)
