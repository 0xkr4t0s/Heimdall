"""Write the entity stream `heimdall-graph` is tested on with FollowTheMoney itself (GRAPH-008).

`every_schema.jsonl` holds one entity of every concrete schema FollowTheMoney ships, with a value for
every property the library lets an entity carry, serialised as `ftm` writes a stream. Heimdall must
import all of it and export the same. The values are made up. It needs only `followthemoney` 4.11, not
Heimdall's Python code.

    uv run --no-project --python 3.12 --with followthemoney==4.11.0 python scripts/rust_parity/ftm_stream_fixtures.py [--check]
"""

import argparse
import io
import sys
from pathlib import Path

from followthemoney import model
from followthemoney.cli.util import write_entity
from followthemoney.entity import ValueEntity

OUT = Path(__file__).parents[2] / "crates/heimdall-graph/tests/fixtures/stream/every_schema.jsonl"

VALUES = {
    "url": ["https://example.org/{n}"],
    "name": ["Example {n}", "Beispiel {n}"],
    # Two people or organisations with the same address would be merged, so each has its own.
    "email": ["contact{n}@example.org"],
    "ip": ["192.0.2.{n}"],
    "address": ["{n} Example Street, Berlin"],
    "date": ["2024-03-{day:02d}", "2023"],
    "phone": ["+4930901820{n:02d}"],
    "country": ["de", "fr"],
    "language": ["deu"],
    "mimetype": ["text/plain"],
    "checksum": ["da39a3ee5e6b4b0d3255bfef95601890afd807{n:02d}"],
    "identifier": ["ID-{n:04d}"],
    "topic": ["sanction"],
    "gender": ["female"],
    "json": ['{{"n": {n}}}'],
    "text": ["Some text, number {n}.\nOn two lines."],
    "html": ["<p>Paragraph {n}</p>"],
    "string": ["value {n}", "Wert {n} «ü»"],
    "number": ["{n}"],
}
# Identifiers whose type or strong identifier rule checks their form.
SPECIAL = {
    "leiCode": lambda n: lei(n),
    "imoNumber": lambda n: "IMO9074729",
    "mmsi": lambda n: "366982330",
    "username": lambda n: f"example{n}",
}


def lei(n: int) -> str:
    body = f"529900EXAMPLE{n:05d}"
    digits = "".join(str(int(c, 36)) for c in body + "00")
    return f"{body}{98 - int(digits) % 97:02d}"


def shipped() -> list:
    return sorted(
        (s for s in model.schemata.values() if not s.abstract and not s.name.startswith("Hd")), key=lambda s: s.name
    )


def stream() -> bytes:
    schemata = shipped()
    out = io.BytesIO()
    for n, schema in enumerate(schemata, start=1):
        entity = ValueEntity(schema, {"id": f"ftm-{schema.name}"})
        for name, prop in sorted(schema.properties.items()):
            if prop.stub:
                continue
            if prop.type.name == "entity":
                fits = [s.name for s in schemata if s is not schema and (prop.range is None or s.is_a(prop.range))]
                entity.add(name, [f"ftm-{fits[n % len(fits)]}"] if fits else [])
            elif name in SPECIAL:
                entity.add(name, SPECIAL[name](n))
            else:
                entity.add(name, [value.format(n=n, day=n % 28 + 1) for value in VALUES[prop.type.name]])
        write_entity(out, entity)
    return out.getvalue()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", help="fail when the committed file differs")
    args = parser.parse_args()
    data = stream()
    if args.check:
        if OUT.read_bytes() != data:
            print(f"{OUT} differs; rerun this script", file=sys.stderr)
            return 1
        return 0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(data)
    return 0


if __name__ == "__main__":
    sys.exit(main())
