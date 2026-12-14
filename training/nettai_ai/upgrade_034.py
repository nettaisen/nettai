"""Adapt a 0.34 reference to 0.35 observations while retaining its published search settings."""

import argparse
import json
from pathlib import Path

import torch
from safetensors import safe_open
from safetensors.torch import load_file, save_file

OLD_HASH = "7f0f525ee6f8f13c"
NEW_HASH = "18eba7b7b72681da"
# (old width, insertion index, corresponding FastLeaf projection)
COLUMNS = {
    "objects": (123, 101, "fl_obj"),
    "hand": (171, 171, "fl_hand"),
    "used": (171, 171, None),
    "slots": (171, 171, None),
    "opp_used": (42, 42, "fl_opp"),
}


def upgrade(src: Path, dst: Path):
    if dst.exists():
        raise FileExistsError(dst)
    with safe_open(src, framework="pt") as f:
        meta = f.metadata()
    arch = json.loads(meta["architecture"])
    spec = arch["spec"]
    if meta["spec_hash"] != OLD_HASH or spec["hash"] != OLD_HASH:
        raise ValueError("expected the 0.34 observation layout")
    tensors = load_file(src)
    sets = {s["name"]: s for s in spec["sets"]}
    for name, (width, at, leaf) in COLUMNS.items():
        keys = [f"enc.{name}.{suffix}" for suffix in ("fc1.weight", "norm_mean", "norm_inv_std")]
        if leaf:
            keys.append(f"{leaf}.weight")
        if sets[name]["width"] != width or any(tensors[k].size(-1) != width for k in keys):
            raise ValueError(f"unexpected 0.34 width for {name}")
        for k in keys:
            t = tensors[k]
            column = torch.full_like(t[..., :1], 1 if k.endswith("norm_inv_std") else 0)
            tensors[k] = torch.cat((t[..., :at], column, t[..., at:]), dim=-1)
        sets[name]["width"] += 1

    # Re-exporting with training defaults would change the reference controller.
    spec["hash"] = meta["spec_hash"] = NEW_HASH
    meta["architecture"] = json.dumps(arch, separators=(",", ":"))
    save_file(tensors, dst, metadata=meta)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("src", type=Path)
    parser.add_argument("dst", type=Path)
    args = parser.parse_args()
    upgrade(args.src, args.dst)
