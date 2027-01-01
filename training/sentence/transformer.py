"""Causal rescoring of candidate paths, with tied input/output embeddings."""
import torch
from torch import nn
from torch.nn import functional as F

from training.sentence.sequence_data import LENGTH

LOG_Z = 9.


class Block(nn.Module):
    def __init__(self, width, expansion):
        super().__init__()
        self.attention_norm = nn.LayerNorm(width)
        self.qkv = nn.Linear(width, 3*width, bias=False)
        self.projection = nn.Linear(width, width, bias=False)
        self.ffn_norm = nn.LayerNorm(width)
        self.expand = nn.Linear(width, expansion*width)
        self.reduce = nn.Linear(expansion*width, width)

    def forward(self, x, mask=None):
        b, length, width = x.size()
        qkv = self.qkv(self.attention_norm(x)).view(b, length, 3, width//64, 64)
        q, k, v = qkv.transpose(1, 3).unbind(2)
        out = F.scaled_dot_product_attention(q, k, v, attn_mask=mask, is_causal=mask is None)
        x = x + self.projection(out.transpose(1, 2).reshape(b, length, width))
        return x + self.reduce(F.gelu(self.expand(self.ffn_norm(x)), approximate="tanh"))


class Transformer(nn.Module):
    def __init__(self, vocab, width, layers, expansion=4):
        super().__init__()
        self.embedding = nn.Embedding(vocab, width)
        self.position = nn.Parameter(torch.empty(LENGTH, width))
        self.blocks = nn.Sequential(*(Block(width, expansion) for _ in range(layers)))
        self.norm = nn.LayerNorm(width)
        self.bias = nn.Parameter(torch.zeros(vocab))
        nn.init.normal_(self.embedding.weight, std=.025)
        nn.init.normal_(self.position, std=.012)
        for block in self.blocks:
            for layer in (block.qkv, block.projection, block.expand, block.reduce):
                scale = (2*layers)**-.5 if layer in (block.projection, block.reduce) else 1.
                nn.init.normal_(layer.weight, std=.024*scale)
                if layer.bias is not None:
                    nn.init.zeros_(layer.bias)

    def forward(self, ids, valid=None, positions=None):
        if positions is None:
            x = self.blocks(self.embedding(ids) + self.position[:ids.shape[1]])
        else:
            # Every supervised span restarts at its original position zero.
            indices = torch.arange(ids.size(1), device=ids.device)
            starts = indices - positions
            mask = ((indices >= starts[:, :, None]) &
                    (indices <= indices[:, None])).unsqueeze(1)
            x = self.embedding(ids) + self.position[positions]
            for layer in self.blocks:
                x = layer(x, mask)
        h = self.norm(x)
        if valid is not None:
            h = h[valid]
        return F.linear(h, self.embedding.weight, self.bias)
