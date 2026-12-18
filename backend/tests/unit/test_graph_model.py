"""ADR-0005: the Hd* extension schemata load into the FtM model (08 §3 Graph). This test is the
upgrade check the ADR asks for: run it after any followthemoney bump."""

from __future__ import annotations

from pathlib import Path

import pytest
from followthemoney import EntityProxy, Model, StatementEntity
from followthemoney.dataset import Dataset

from heimdall.graph.identity import STRONG_IDS
from heimdall.graph.model import EXTENSION_PATH, HeimdallModel, model

# 03 §2.2: every schema in the table (plus HdAirplane) is in the YAML, and nothing else is.
DOCUMENTED = {
    "HdDomain": "Thing",
    "HdIpAddress": "Thing",
    "HdCertificate": "Thing",
    "HdDnsRecord": "Interest",
    "HdBreach": "Thing",
    "HdWebResult": "Thing",
    "HdMediaFrame": "Image",
    "HdOnionService": "Thing",
    "HdAreaOfInterest": "Thing",
    "HdConflictEvent": "Event",
    "HdGeolocation": "Thing",
    "HdAirplane": "Airplane",
    "HdResolvesTo": "Interest",
    "HdUsesCertificate": "Interest",
    "HdSameAvatar": "Interest",
    "HdAppearsIn": "Interest",
    "HdProfileLink": "Interest",
}
# 03 §2.1: the FtM core schemata Heimdall relies on, checked against the installed library.
FTM_CORE = [
    "Person", "Organization", "Company", "PublicBody", "LegalEntity", "UserAccount", "HyperText",
    "Document", "Image", "Video", "Audio", "Vessel", "Airplane", "Vehicle", "Address", "Event",
    "Ownership", "Directorship", "Membership", "Employment", "Family", "Associate", "UnknownLink",
    "Identification", "Sanction", "Note", "Mention",
]  # fmt: skip


def test_graph_extension_schemata_load() -> None:
    assert model.extension_schemata == sorted(DOCUMENTED)
    for name, parent in DOCUMENTED.items():
        assert model[name].is_a(parent), name
    for name in FTM_CORE:
        assert model.get(name) is not None, name


def test_graph_model_is_ftm_singleton() -> None:
    # FtM resolves schema names through Model.instance() when it reads entities back.
    assert Model.instance() is model
    proxy = model.make_entity("HdDomain")
    proxy.id = "hd-x"
    proxy.add("name", "example.com")
    assert EntityProxy.from_dict(proxy.to_dict()).schema.name == "HdDomain"


def test_graph_statement_entity_round_trip() -> None:
    entity = StatementEntity(Dataset.make({"name": "case", "title": "Case"}), {"schema": "HdIpAddress"})
    entity.id = "hd-ip"
    entity.add("ipAddress", "192.0.2.1")
    assert "ipAddress" in {s.prop for s in entity.statements}
    assert entity.caption == "192.0.2.1"


@pytest.mark.parametrize(
    ("schema", "source", "target"),
    [
        ("HdResolvesTo", "domain", "ipAddress"),
        ("HdUsesCertificate", "domain", "certificate"),
        ("HdSameAvatar", "subject", "object"),
        ("HdAppearsIn", "subject", "document"),
        ("HdProfileLink", "account", "page"),
    ],
)
def test_graph_relationship_schemata_are_edges(schema: str, source: str, target: str) -> None:
    edge = model[schema]
    assert edge.edge
    assert edge.source_prop is not None and edge.source_prop.name == source
    assert edge.target_prop is not None and edge.target_prop.name == target


def test_graph_reverse_properties_reach_ftm_schemata() -> None:
    assert model["Video"].get("frames") is not None
    assert model["UserAccount"].get("sameAvatarAs") is not None
    assert model["Person"].get("appearsIn") is not None  # range Thing reaches every descendant
    assert model["HdDomain"].get("resolvesTo") is not None
    assert model["UserAccount"].get("profileLinks") is not None


def test_graph_every_strong_id_names_a_schema() -> None:
    assert set(STRONG_IDS) <= set(model.schemata)


def test_graph_extension_names_need_the_prefix(tmp_path: Path) -> None:
    bad = tmp_path / "bad.yml"
    bad.write_text("Person:\n  extends: [Thing]\n  properties: {}\n")
    with pytest.raises(ValueError, match="must start with 'Hd'"):
        HeimdallModel(extension=bad)
    assert EXTENSION_PATH.exists()
