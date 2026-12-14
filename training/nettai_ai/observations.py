"""Reuse sparse self-play observations across multiple passes on one GPU."""

from __future__ import annotations

import numpy as np
import torch

from .hybrid_model import HybridSpec, unpack_csr_batch


def _rows(batch, token):
    """Map each logical slot to a source row. Index zero is the padding token."""
    name = token.source
    offsets = batch["offsets"][name]
    positions = batch["pos"][name]
    lengths = np.diff(offsets)
    rows = np.repeat(np.arange(len(lengths), dtype=np.int32), lengths)
    indices = np.arange(1, len(positions) + 1, dtype=np.int32)
    if token.name != name or token.first:
        selected = (positions >= token.first) & (positions < token.first + token.count)
        positions, rows, indices = positions[selected], rows[selected], indices[selected]
        lengths = np.bincount(rows, minlength=len(lengths))
    if token.name in ("slots", "panels", "hand") or token.count == 1:
        columns = positions - token.first
        capacity, lengths = token.count, None
    else:
        # Non-spatial sets are packed in source order. Keep per-example lengths
        # on the host to trim each minibatch without syncing the device.
        capacity = max(1, int(lengths.max(initial=0)))
        columns = np.arange(len(rows), dtype=np.int32) - np.repeat(np.cumsum(lengths, dtype=np.int32) - lengths, lengths)
    table = np.zeros((len(offsets) - 1, capacity), dtype=np.int32)
    table[rows, columns] = indices
    return table, lengths


def _padded(values, dtype, device):
    result = torch.empty((len(values) + 1, values.shape[1]), device=device, dtype=dtype)
    result[0].zero_()
    result[1:].copy_(torch.from_numpy(values))
    return result


class ObservationCache:
    """Upload each source once. The hand and used chip share their source."""

    def __init__(self, batch, spec: HybridSpec, device):
        self.device = device
        self.sets = {}
        sources = {}
        for token in spec.sets:
            key = token.source
            if key not in sources:
                sources[key] = (_padded(batch["x"][key], torch.float32, device),
                                _padded(batch["ids"][key], torch.int64, device))
            table, lengths = _rows(batch, token)
            self.sets[token.name] = (*sources[key], torch.from_numpy(table).to(device), lengths)

    def __call__(self, indices):
        indices = np.asarray(indices, dtype=np.int64)
        examples = torch.as_tensor(indices, device=self.device)
        out = {"x": {}, "ids": {}, "mask": {}}
        for name, (x, ids, table, lengths) in self.sets.items():
            rows = table.index_select(0, examples)
            if lengths is not None:
                rows = rows[:, :max(1, int(lengths[indices].max(initial=0)))]
            out["mask"][name] = rows != 0
            flat = rows.reshape(-1)
            for key, src in (("x", x), ("ids", ids)):
                out[key][name] = src.index_select(0, flat).view(*rows.shape, src.shape[1])
        return out


def gatherer(batch, spec: HybridSpec, device):
    """Reserve at least half the available CUDA memory for the model and training."""
    if device.type == "cuda":
        sources = {s.source for s in spec.sets}
        storage = sum(4 * batch["x"][n].size + 8 * batch["ids"][n].size for n in sources)
        tables = sum(4 * s.count * (len(batch["offsets"][s.source]) - 1) for s in spec.sets)
        if storage + tables < torch.cuda.mem_get_info(device)[0] // 2:
            try:
                return ObservationCache(batch, spec, device)
            except torch.cuda.OutOfMemoryError:
                pass
    return lambda indices: unpack_csr_batch(batch, indices, spec, device)
