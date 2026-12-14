import json

import pytest
import torch
from safetensors import safe_open
from safetensors.torch import save_file

from nettai_ai.upgrade_034 import COLUMNS, NEW_HASH, OLD_HASH, upgrade


def test_preserve_reference_settings_and_predictions(tmp_path):
    src, dst = tmp_path / "old.safetensors", tmp_path / "new.safetensors"
    settings = json.dumps({"hard": {"combo_4way": True, "delay": 8, "prior": 0.01}})
    old = {}
    sets = []
    for name, (width, _, leaf) in COLUMNS.items():
        sets.append(dict(name=name, width=width))
        old[f"enc.{name}.fc1.weight"] = torch.randn(4, width)
        old[f"enc.{name}.norm_mean"] = torch.randn(width)
        old[f"enc.{name}.norm_inv_std"] = torch.rand(width)
        if leaf:
            old[f"{leaf}.weight"] = torch.randn(4, width)
    old["fight1.bias"] = torch.randn(4)
    arch = json.dumps(dict(spec=dict(hash=OLD_HASH, sets=sets)))
    save_file(old, src, metadata=dict(architecture=arch, spec_hash=OLD_HASH, levels=settings, k="4"))
    upgrade(src, dst)
    with safe_open(dst, framework="pt") as f:
        assert f.metadata()["levels"] == settings
        assert f.metadata()["k"] == "4"
        spec = json.loads(f.metadata()["architecture"])["spec"]
        assert f.metadata()["spec_hash"] == spec["hash"] == NEW_HASH
        assert torch.equal(old["fight1.bias"], f.get_tensor("fight1.bias"))
        for s in spec["sets"]:
            name = s["name"]
            width, at, leaf = COLUMNS[name]
            assert s["width"] == width + 1
            # Exercise both zero and nonzero values for the new observation.
            x = torch.randn(2, width + 1, dtype=torch.float64)
            x[:, at] = torch.tensor([0., 1.])
            y = torch.cat((x[:, :at], x[:, at+1:]), dim=1)
            prefix = f"enc.{name}."
            def project(z, get):
                normalized = (z - get(prefix + "norm_mean")) * get(prefix + "norm_inv_std")
                return normalized @ get(prefix + "fc1.weight").double().T
            torch.testing.assert_close(project(x, f.get_tensor), project(y, old.__getitem__))
            if leaf:
                key = f"{leaf}.weight"
                torch.testing.assert_close(x @ f.get_tensor(key).double().T, y @ old[key].double().T)
    with pytest.raises(FileExistsError):
        upgrade(src, dst)
    with pytest.raises(ValueError, match="0.34"):
        upgrade(dst, tmp_path / "wrong.safetensors")
