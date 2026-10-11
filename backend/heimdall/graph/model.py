"""The FtM model with Heimdall's `Hd*` extension schemata (03 §2, ADR-0005).

`model` is FtM's own schema set plus `schema/heimdall.yml`, built once at import. It also replaces
FtM's `Model.instance()` singleton, because FtM resolves schema names through that singleton when it
deserialises entities and statements; without the swap an `HdDomain` read back from JSON would fail.
Always import `model` from here, never `followthemoney.model`, which stays the library's plain set.
"""

from __future__ import annotations

import os
from pathlib import Path

import yaml
from followthemoney import Model
from followthemoney.settings import MODEL_PATH

EXTENSION_PATH = Path(__file__).parent / "schema" / "heimdall.yml"
EXTENSION_PREFIX = "Hd"


class HeimdallModel(Model):
    """FtM's schema directory plus one extension file, generated together so the extension
    schemata can extend and reference FtM's (and get FtM's reverse properties)."""

    __slots__ = ()

    def __init__(self, ftm_path: str = MODEL_PATH, extension: Path = EXTENSION_PATH) -> None:
        self.path = ftm_path
        self.schemata = {}
        self.properties = set()
        self.qnames = {}
        for dirpath, _, filenames in os.walk(ftm_path):
            for filename in sorted(filenames):
                self._load(os.path.join(dirpath, filename))
        ftm_names = set(self.schemata)
        if clashes := sorted(n for n in ftm_names if n.startswith(EXTENSION_PREFIX)):
            raise ValueError(f"FtM now defines {clashes}; rename the Heimdall extension schemata")
        with extension.open(encoding="utf-8") as fh:
            names: dict[str, object] = yaml.safe_load(fh)
        if unprefixed := sorted(n for n in names if not n.startswith(EXTENSION_PREFIX)):
            raise ValueError(f"extension schemata must start with {EXTENSION_PREFIX!r}: {unprefixed}")
        self._load(str(extension))
        self.generate()

    @property
    def extension_schemata(self) -> list[str]:
        return sorted(name for name in self.schemata if name.startswith(EXTENSION_PREFIX))


model = HeimdallModel()
Model._instance = model  # pyright: ignore[reportPrivateUsage]
