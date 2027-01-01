"""Joint Latin boundary, case and homophone classification from raw key pairs."""
import torch
from torch import nn
from torch.nn import functional as F

from training.recall.recurrent import train

LENGTH = 24


class KeyModel(nn.Module):
    def __init__(self, dim=128):
        super().__init__()
        self.table = nn.Embedding(37**2, dim, padding_idx=0)
        self.blocks = nn.GRU(dim, dim, 2, bidirectional=True, batch_first=True, dropout=.12)
        self.out = nn.Linear(dim*2, 72)
        self.drop = nn.Dropout(.12)
        nn.init.normal_(self.table.weight, std=.18)
        with torch.no_grad():
            self.table.weight[0].zero_()

    def forward(self, x):
        pairs = x*37 + F.pad(x[:, 1:], (0, 1))
        hidden = self.blocks(self.table(pairs))[0]
        return self.out(self.drop(hidden)).float()


def loss(net, batch):
    keys, raw = batch.unbind(-1)
    logits = net(keys).flatten(0, 1)
    tags = raw.clamp_max(5).flatten()
    classes = (raw-4).clamp_min(0).flatten()
    return (F.cross_entropy(logits[:, :6], tags, ignore_index=0)
            + F.cross_entropy(logits[:, 6:], classes, ignore_index=0))


if __name__ == "__main__":
    phases = [(36000, .0028, [235, 85, 136, 32, 24]), (7500, .0006, [96, 30, 338, 24, 24])]
    train("keys", KeyModel, loss, phases, seed=917, stride=4, length=LENGTH,
          warmup=10, floor=.12, decay=.015)
