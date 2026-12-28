"""Learn topic similarity between two-syllable words from shared neighbours."""
from collections import Counter

import torch


WIDTH = 48


def character_links(counts, words, degree):
    # Character nodes connect related but rarely adjacent words. Downweight
    # characters that occur across many unrelated words.
    uses = Counter(ch for word in words if degree[word] > 1 for ch in word)
    for word in sorted(words):
        if degree[word]:
            for ch in word:
                if uses[ch] >= 3:
                    yield word, ch, 1.75 * min(1, (45 / uses[ch])**.65)
    for text, count in counts.items():
        if len(text) == 3:
            for word, ch in ((text[:2], text[2]), (text[1:], text[0])):
                if degree[word] and uses[ch] >= 3:
                    yield word, ch, .16 * min(count, 2000)**.17


def smooth(vocab, vectors, degree):
    # For a sparsely observed word, borrow evidence from words sharing a
    # character. A polysemous character has a shorter centroid, hence less
    # influence. Shrink estimates based on very few related words as well.
    nodes = {ch: i for i, ch in enumerate(sorted(set("".join(vocab))))}
    indices = torch.tensor([[nodes[ch] for ch in word] for word in vocab])
    mass = torch.bincount(indices.flatten()).float()[:, None]
    centers = vectors.new_zeros(len(nodes), vectors.shape[1])
    for column in indices.T:
        centers.index_add_(0, column, vectors)
    prior = (centers / mass.clamp_min(12))[indices]
    prior = (prior * prior.norm(dim=2, keepdim=True)).sum(1)
    support = torch.tensor([degree[word] for word in vocab], dtype=vectors.dtype)[:, None]
    return torch.nn.functional.normalize(vectors + (8 / support) * prior, dim=1)


def embeddings(cn, counts):
    # Fix the reduction order for CPU graph normalization and factorization.
    torch.set_num_threads(5)
    words = {word for code, rows in cn.items() if len(code) == 4 for word, _ in rows[:8]}
    edges = [(text[:2], text[2:], min(count, 2000)**.17)
             for text, count in counts.items() if len(text) == 4 and text[:2] != text[2:]
             and text[:2] in words and text[2:] in words]
    degree = Counter(word for left, right, _ in edges for word in (left, right))
    links = list(character_links(counts, words, degree))
    vocab = sorted(word for word, n in degree.items() if n >= 3)
    nodes = vocab + sorted({ch for _, ch, _ in links})
    if not vocab or len(nodes) <= WIDTH:
        raise ValueError("Insufficient word co-occurrences for topic training")
    index = {node: i for i, node in enumerate(nodes)}
    edges.extend(links)
    left, right, weights = zip(*((index[a], index[b], weight)
                                 for a, b, weight in edges if a in index and b in index))
    n = len(nodes)
    pairs = torch.tensor([left + right, right + left])
    weight = torch.tensor(weights + weights)
    mass = torch.bincount(pairs[0], weights=weight, minlength=n) + 3
    weight /= torch.sqrt(mass[pairs[0]] * mass[pairs[1]])
    graph = torch.sparse_coo_tensor(pairs, weight, (n, n)).coalesce()

    # Subspace iteration, discarding the leading popularity direction.
    x = torch.randn(n, WIDTH + 1, generator=torch.Generator().manual_seed(17))
    for _ in range(6):
        x = torch.linalg.qr(graph @ x, mode="reduced").Q
    x = graph @ x
    x = x @ torch.linalg.eigh(x.T @ x).eigenvectors[:, :-1]
    x = torch.nn.functional.normalize(x, dim=1)[:len(vocab)]
    if not torch.isfinite(x).all() or (x.norm(dim=1) < .99).any():
        raise ValueError("Invalid topic vectors")
    return vocab, smooth(vocab, x, degree)
