"""Select the same training device for retrieval and sentence models."""

import torch

DEVICE = "cuda" if torch.cuda.is_available() else "cpu"
