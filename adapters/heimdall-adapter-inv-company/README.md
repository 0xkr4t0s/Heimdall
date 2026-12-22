# heimdall-adapter-inv-company

The adapter `inv_company` (card W2.10, INV-005): a company, its officers, its owners and its direct
subsidiaries, from three registers. It is new in Rust.

| Register | Covers | Key |
|----------|--------|-----|
| Companies House | The UK's companies: officers, people with significant control, what was filed instead | `HEIMDALL_ADAPTER__INV_COMPANY__COMPANIES_HOUSE_API_KEY` (free account) |
| GLEIF | Every company with an LEI: direct and ultimate parent, or why none is reported, and direct subsidiaries | none |
| OpenCorporates | Other countries' registers: officers, and a controlling entity where known | `HEIMDALL_ADAPTER__INV_COMPANY__OPENCORPORATES_API_TOKEN` (paid plan) |

A register without its key is not asked, and the run says so. It is one adapter and not three because
what one register says leads to the next: an LEI record holds the UK number that opens the company at
Companies House, and the other way round.

## The query

| Written | Read as |
|---------|---------|
| `529900T8BM49AURSDO55`, `lei:…` | An LEI, check digits verified |
| `00445790`, `445790`, `SC123456` | A Companies House number |
| `fr:552 100 554`, `us-de:2927442` | That jurisdiction's number |
| `HRB 1234 B` with `jurisdiction` = `de` | The same |
| Anything else | A name |

A name opens only companies of exactly that name (`names::same_name`: case, dots and the way a legal
form is written don't count), those in business first, `max_companies` (3) of them. Every other search
result is a `CompanyCandidate` with the query that looks it up, and stays out of the graph.

OpenCorporates allows few calls a month, so it is not asked for a company Companies House answered for.

## Results and graph

The first result, `CompanyLookup`, says what each register did (`found`, `nothing`, `not_asked`,
`failed`). A `CompanyRecord` follows for each company and register, then the candidates. When nothing
was found and a register failed, the run fails before it gives out anything, so a retry repeats
nothing. With an answer in hand the failure is only named.

`src/graph.rs` writes `Company`, `Person`, `LegalEntity`, `Address`, `Directorship` and `Ownership`,
each statement citing the answer it was read from (03 §5). Two choices worth knowing:

- An owner who is also an officer of the same company (same first name, surname and month of birth) is
  one person. The register keeps the two lists apart.
- German, American, Canadian and Emirati numbers are kept as `idNumber`, not `registrationNumber`:
  courts and states give out the same number twice, so it names no one company.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input, and how the query is read |
| `src/names.rs` | Whether two names are the same |
| `src/record.rs` | The results, in one shape for the three registers |
| `src/companies_house.rs`, `src/gleif.rs`, `src/opencorporates.rs` | Each register's answers (pure) |
| `src/graph.rs` | Records to entities |
| `src/lib.rs` | The run |
| `tests/fixtures/` | Written by hand: see its `README.md` |

## GLEIF's search

Checked against the real register on 2026-12-22; it has three habits the search works around:

- Results come in no useful order: `BP P.L.C.` is 33rd of 616 for `BP`. Up to `max_search_pages` (5)
  pages of 200 are read, and the run says when there were more.
- Whole words are matched: `Siemens AG` doesn't find `Siemens Aktiengesellschaft`. The legal form is
  left out of the search, and compared afterwards.
- A comma in a filter means "or". It is used to ask for a number with and without its spaces, and
  taken out of names.

## Not checked live

Companies House and OpenCorporates, for want of a key. Set the two settings above, run the canaries
(`cargo test -p heimdall-adapter-inv-company -- --ignored`) and check:

- Companies House: 100 officers and owners a page.
- OpenCorporates: the shape of `controlling_entity` and `ultimate_controlling_company`, which its
  documentation doesn't give, and the calls the plan allows.
