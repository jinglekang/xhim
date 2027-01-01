"""Estimate character probabilities from a sequence of syllables in one pass."""
import torch
from torch import nn
from torch.nn import functional as F
import json
import numpy as np

from training.corpus.language_data import LANGUAGE
from training.recall.recurrent import train

def alphabet():
    groups = json.loads((LANGUAGE / "encoding.json").read_bytes())["groups"]
    chars = "".join(sorted(set("".join(groups.values()))))
    ids = {c: i+1 for i, c in enumerate(chars)}
    lookup = np.zeros((704, 64), np.int64)
    for code, word in groups.items():
        i = (ord(code[0])-97)*26 + ord(code[1])-96
        lookup[i, 1:len(word)+1] = [ids[c] for c in word]
    return chars, lookup


LENGTH = 12
DIM = 256


class Phonetic(nn.Module):
    def __init__(self, lookup, n):
        super().__init__()
        self.table = nn.Embedding(704, DIM, padding_idx=0)
        self.blocks = nn.GRU(DIM, DIM, 2, bidirectional=True, batch_first=True, dropout=.15)
        self.hidden = nn.Linear(2*DIM, DIM)
        self.out = nn.Linear(DIM, n)
        self.drop = nn.Dropout(.1)
        nn.init.normal_(self.table.weight, std=.18)
        nn.init.normal_(self.out.weight, std=.04)
        with torch.no_grad():
            self.table.weight[0].zero_()
        self.register_buffer("vocab", torch.from_numpy(lookup))

    def forward(self, codes):
        syllables = codes.clamp_max(703)
        states = self.blocks(self.table(syllables))[0]
        options = self.vocab[syllables]
        scores = self.out(self.drop(self.hidden(states).relu())).gather(-1, options)
        return scores.float().masked_fill(options == 0, -10000.)


def loss(net, batch):
    codes, labels = batch.unbind(-1)
    logits = net(codes)
    mask = (codes > 0) & (codes < 700) & (labels > 0) & (labels <= 60)
    return F.cross_entropy(logits.flatten(0, 1), (labels*mask).flatten(), ignore_index=0)


if __name__ == "__main__":
    chars, lookup = alphabet()
    phases = [(70000, .0025, [320, 64, 56, 56, 16])]
    train("phonetic", lambda: Phonetic(lookup, len(chars)+1), loss, phases,
          seed=918, stride=2, length=LENGTH, warmup=30, floor=.10, decay=.01)
