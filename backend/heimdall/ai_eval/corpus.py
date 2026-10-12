"""The eval corpus (08 §6): short documents and, in `expected.jsonl`, what each one states.

One line per document:

    {"doc": "03_news_fraud_trial.txt",
     "entities": [{"id": "p1", "schema": "Person", "names": ["Pieter Van Aelst"]}, ...],
     "relations": [{"schema": "Family", "from": "p1", "to": "p2"}, ...]}

- `origin`, `source_url` and `original_name` are what the evidence item would carry (default: an
  upload with neither); with the file's type they give the prompt's `{{source}}` through
  `ai_extract`'s own `describe_source`, so the eval sends what production sends.
- An entity's `schema` is one schema or a list of acceptable ones (a company named only by its name
  can fairly be a Company or an Organization); the first is the one recall is counted under.
  `names` are the identifying values the document gives for it (a name as written, a username, a
  domain, an IP, an IMO number), the first exactly as the text has it. A proposed entity matches
  when one of its identifying values is one of them.
- A relation is a relationship entity (`Employment`, `Ownership`, ... from `from` to `to`, see
  `RELATION_ENDS`) or a link on an entity (`{"schema": "UserAccount", "prop": "owner", "from":
  account, "to": owner}`). `schema` may be a list here too.
- `optional: true` marks something a careful reader may or may not take from the text (a city named
  in passing, a link the text only implies). It isn't needed for recall, and proposing it isn't a
  false positive.
"""

from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated, Literal

from pydantic import BaseModel, BeforeValidator, ConfigDict, Field

from heimdall.adapters.ai_extract.parse import SCHEMATA, describe_source
from heimdall.evidence.text import searchable_text

CORPUS_DIR = Path(__file__).resolve().parents[2] / "tests" / "ai_eval" / "corpus"
EXPECTED = "expected.jsonl"
MIMES = {".txt": "text/plain", ".html": "text/html", ".vtt": "text/vtt"}

# Relationship schemata and the link properties at their two ends, (from, to): the person or owner
# side first. These aren't counted as entities, only as relations.
RELATION_ENDS: dict[str, tuple[str, str]] = {
    "Ownership": ("owner", "asset"),
    "Employment": ("employee", "employer"),
    "Membership": ("member", "organization"),
    "Directorship": ("director", "organization"),
    "Family": ("person", "relative"),
    "Associate": ("person", "associate"),
    "UnknownLink": ("subject", "object"),
}
# Relations whose direction the text rarely settles: either way round matches.
UNDIRECTED = frozenset({"Family", "Associate", "UnknownLink"})


_EDGES = " .,;:'\"()@\u201c\u201d\u2018\u2019"  # straight and curly quotes


class CorpusError(Exception):
    pass


def _listify(value: object) -> object:
    return [value] if isinstance(value, str) else value


Schemata = Annotated[list[str], BeforeValidator(_listify), Field(min_length=1)]


class ExpectedEntity(BaseModel):
    model_config = ConfigDict(extra="forbid", populate_by_name=True)

    id: str
    schemata: Schemata = Field(alias="schema")
    names: list[str] = Field(min_length=1)
    optional: bool = False


class ExpectedRelation(BaseModel):
    model_config = ConfigDict(extra="forbid", populate_by_name=True)

    schemata: Schemata = Field(alias="schema")
    prop: str | None = None  # for a link on an entity (UserAccount.owner, Vessel.operator)
    from_: str = Field(alias="from")
    to: str
    optional: bool = False


class ExpectedDoc(BaseModel):
    model_config = ConfigDict(extra="forbid")

    doc: str
    origin: Literal["upload", "capture", "download", "api", "derived"] = "upload"
    source_url: str | None = None
    original_name: str | None = None
    entities: list[ExpectedEntity] = Field(default_factory=list[ExpectedEntity])
    relations: list[ExpectedRelation] = Field(default_factory=list[ExpectedRelation])


@dataclass(frozen=True)
class Document:
    expected: ExpectedDoc
    text: str  # what ai_extract would read: `searchable_text` of the file

    @property
    def name(self) -> str:
        return self.expected.doc

    @property
    def source(self) -> str:
        """The prompt's `{{source}}`, exactly as `ai_extract` would describe this evidence."""
        e = self.expected
        mime = MIMES[Path(e.doc).suffix]
        return describe_source(mime, e.origin, e.source_url, e.original_name)


def fingerprint(directory: Path = CORPUS_DIR) -> str:
    """SHA-256 over expected.jsonl and every document it lists, so a baseline is only compared with
    runs on the same corpus."""
    expected = (directory / EXPECTED).read_bytes()
    h = hashlib.sha256(expected)
    for line in expected.decode("utf-8").splitlines():
        if line.strip():
            name = json.loads(line)["doc"]
            h.update(b"\0" + name.encode() + b"\0" + (directory / name).read_bytes())
    return h.hexdigest()


def fold(value: str) -> str:
    """How identifying values are compared: case-folded, whitespace collapsed, and without the
    punctuation a name tends to pick up at its ends (`@handle`, `Inc.`, quotes)."""
    return " ".join(value.split()).casefold().strip(_EDGES)


def load(directory: Path = CORPUS_DIR) -> list[Document]:
    """Every document with its expectations, checked: see `check`."""
    path = directory / EXPECTED
    if not path.is_file():
        raise CorpusError(f"no {EXPECTED} in {directory}")
    docs: list[Document] = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        if not line.strip():
            continue
        try:
            expected = ExpectedDoc.model_validate_json(line)
        except ValueError as exc:
            raise CorpusError(f"{EXPECTED} line {number}: {exc}") from exc
        file = directory / expected.doc
        mime = MIMES.get(file.suffix)
        if mime is None or not file.is_file():
            raise CorpusError(f"{expected.doc}: missing, or not one of {', '.join(MIMES)}")
        text = searchable_text(mime, file.read_bytes())
        if text is None:
            raise CorpusError(f"{expected.doc}: no text")
        docs.append(Document(expected=expected, text=text))
    names = [d.name for d in docs]
    if len(set(names)) != len(names):
        raise CorpusError(f"{EXPECTED} lists a document twice")
    for doc in docs:
        check(doc)
    return docs


def check(doc: Document) -> None:
    """Expectations that can't be scored fairly are errors: unknown schemata or link props, ids
    that are used twice or never defined, and a first name the text doesn't contain (the other names may be
    forms a model fairly normalises to, like a plural or a name without its legal form)."""
    where = doc.name
    ids: dict[str, ExpectedEntity] = {}
    folded = fold(doc.text)
    for ent in doc.expected.entities:
        if ent.id in ids:
            raise CorpusError(f"{where}: id {ent.id} defined twice")
        ids[ent.id] = ent
        for schema in ent.schemata:
            if schema not in SCHEMATA or schema in RELATION_ENDS:
                raise CorpusError(f"{where}: {ent.id} has schema {schema!r}, which isn't an entity type")
        if fold(ent.names[0]) not in folded:
            raise CorpusError(f"{where}: {ent.id}'s first name {ent.names[0]!r} is not in the text")
    for rel in doc.expected.relations:
        for end in (rel.from_, rel.to):
            if end not in ids:
                raise CorpusError(f"{where}: relation to undefined id {end}")
            if ids[end].optional and not rel.optional:
                raise CorpusError(f"{where}: a required relation can't end at optional {end}")
        for schema in rel.schemata:
            if rel.prop is None and schema not in RELATION_ENDS:
                raise CorpusError(f"{where}: {schema!r} is not a relationship schema (give a prop?)")
            if rel.prop is not None and rel.prop not in SCHEMATA.get(schema, frozenset()):
                raise CorpusError(f"{where}: {schema} has no link {rel.prop!r}")
