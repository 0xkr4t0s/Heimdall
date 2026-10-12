"""03 §3/§5 statement values, derived edges, and the fake context's emit_entity (GRAPH-001/002)."""

from __future__ import annotations

import pytest

from heimdall.adapters.demo_echo import DemoEcho
from heimdall.adapters.testing import FakeContext
from heimdall.graph.edges import EdgeSpec, edges_for
from heimdall.graph.identity import entity_id
from heimdall.graph.props import InvalidProps, caption, clean_props, pivot_forms


def by_prop(schema: str, props: dict[str, object]) -> dict[str, list[tuple[str, str | None]]]:
    out: dict[str, list[tuple[str, str | None]]] = {}
    for v in clean_props(schema, props):
        out.setdefault(v.prop, []).append((v.value, v.value_norm))
    return out


def test_graph002_values_are_cleaned_by_type_and_get_pivot_forms() -> None:
    got = by_prop(
        "Person",
        {
            "name": ["  Jane   Doe ", "Jane Doe"],
            "email": "Jane.Doe+osint@Example.COM",
            "birthDate": "1990-1-2",
            "website": "https://Example.com/about/?utm_source=x#top",
            "description": "Long free text is no pivot",
        },
    )
    assert got["name"] == [("Jane Doe", "jane doe")]  # duplicates collapse after cleaning
    assert got["email"] == [("Jane.Doe+osint@example.com", "jane.doe+osint@example.com")]
    assert got["birthDate"] == [("1990-01-02", "1990-01-02")]
    assert got["website"][0][1] == "https://example.com/about"
    assert got["description"] == [("Long free text is no pivot", None)]


def test_graph002_strong_identifier_props_use_their_03_rule() -> None:
    assert by_prop("HdDomain", {"name": "WWW.Example.COM."})["name"] == [
        ("WWW.Example.COM.", "www.example.com")
    ]
    assert by_prop("UserAccount", {"service": "GitHub", "username": "@JohnDoe"})["username"] == [
        ("@JohnDoe", "johndoe")
    ]


def test_graph002_national_phone_numbers_use_the_entity_country() -> None:
    got = by_prop("Person", {"phone": "020 7946 0018", "country": "gb"})
    assert got["phone"] == [("+442079460018", "+442079460018")]


@pytest.mark.parametrize(
    ("schema", "props", "message"),
    [
        ("Nope", {"name": "x"}, "no such schema"),
        ("Thing", {"name": "x"}, "abstract"),
        ("Person", {"shoeSize": "44"}, "no property"),
        ("Person", {"birthDate": "not a date"}, "not a valid date"),
        ("Person", {"email": "not an email"}, "not a valid email"),
        ("Person", {"ownershipOwner": "hd-x"}, "reverse property"),
    ],
)
def test_graph002_bad_props_raise_instead_of_being_dropped(
    schema: str, props: dict[str, str], message: str
) -> None:
    with pytest.raises(InvalidProps, match=message):
        clean_props(schema, props)


def test_ai001_on_invalid_skips_bad_values_and_reports_them() -> None:
    seen: list[str] = []
    props = {"name": " Ann Lee ", "email": ["not an email", "ann@example.com"], "colour": "red"}
    values = clean_props("Person", props, on_invalid=seen.append)
    assert [(v.prop, v.value, v.raw) for v in values] == [
        ("name", "Ann Lee", "Ann Lee"),
        ("email", "ann@example.com", "ann@example.com"),
    ]
    assert len(seen) == 2 and "not a valid email" in seen[0] and "no property 'colour'" in seen[1]


def test_graph_pivot_forms_cover_each_rule_that_accepts_the_value() -> None:
    assert "foo@example.com" in pivot_forms(" Foo@Example.COM ")
    assert "johndoe" in pivot_forms("@JohnDoe")
    assert "1.2.3.4" in pivot_forms("::ffff:1.2.3.4")
    assert pivot_forms("   ") == []


def test_graph_caption_follows_ftm() -> None:
    assert caption("Person", "hd-u-x", [("name", "Jane Doe"), ("email", "j@example.com")]) == "Jane Doe"


def test_graph_edge_schema_makes_one_edge_per_source_target_pair() -> None:
    edges = edges_for(
        "Ownership",
        "hd-own",
        [("owner", "hd-a"), ("owner", "hd-b"), ("asset", "hd-c"), ("proof", "hd-doc"), ("role", "x")],
    )
    assert set(edges) == {
        EdgeSpec("hd-a", "hd-c", "hd-own", "Ownership", None, True),
        EdgeSpec("hd-b", "hd-c", "hd-own", "Ownership", None, True),
        EdgeSpec("hd-own", "hd-doc", None, "Ownership", "proof", True),
    }


def test_graph_entity_props_of_other_schemata_are_property_edges() -> None:
    assert edges_for("UserAccount", "hd-acc", [("owner", "hd-p"), ("username", "jd")]) == [
        EdgeSpec("hd-acc", "hd-p", None, "UserAccount", "owner", True)
    ]
    (avatar,) = edges_for("HdSameAvatar", "hd-s", [("subject", "hd-1"), ("object", "hd-2")])
    assert avatar.directed is False


async def test_graph001_fake_context_emits_like_the_store() -> None:
    ctx = FakeContext(DemoEcho())
    domain = await ctx.emit_entity("HdDomain", {"name": "Example.com"})
    again = await ctx.emit_entity("HdDomain", {"name": "example.com.", "registrar": "Gandi"})
    assert domain == again == entity_id("case", "HdDomain", {"name": "example.com"})
    assert ctx.entities[domain].props == {"name": ["Example.com", "example.com."], "registrar": ["Gandi"]}
    with pytest.raises(AssertionError, match="not emitted"):
        await ctx.emit_entity("HdResolvesTo", {"domain": domain, "ipAddress": "hd-missing"})
    with pytest.raises(InvalidProps):
        await ctx.emit_entity("HdDomain", {"nme": "typo.example"})
