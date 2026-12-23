# heimdall-adapter-inv-plate

The adapter `inv_plate` (card W2.17, INV-012, ADR-0073): which vehicle a number plate is on, from the
services that know the plate's country. It never says who keeps the vehicle.

| Input | |
|-------|---|
| `plate` | The plate, with or without spaces and hyphens. Also `gb:AB12CDE` or `us-ca:7ABC123`, which name the country (`[pivot] NumberPlate`) |
| `country` | By code or name |
| `state` | The state or province, in its short form, for AU, CA, PK and US |
| `all_services` | Ask every service, not only until one has the vehicle. Paid ones then cost a lookup each |

The first result, `PlateLookup`, says how each service answered. Then comes a `VehicleRecord` per service
that has the vehicle, which also becomes a `Vehicle` in the graph.

The services, their countries and what a key costs are in `heimdall_core::plates::SERVICES`. Keys come
from Settings (the job runner puts them into the config) or from `HEIMDALL_ADAPTER__INV_PLATE__…`.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/services.rs` | Reading each service's answer, and what of it is kept (pure) |
| `src/record.rs` | The results |
| `src/lib.rs` | The run: requests, order, failures, evidence, graph |

## What is checked

RDW, Israel's and Greece's registers answered live on 2026-12-23. The canary asks Greece's for its own
sample plate. The answers in `tests/fixtures/` are made up in the services' documented formats.

To check with the first key of each other service:

- DVLA, Statens vegvesen, MotorAPI, baza-gai, CarsXE: that the fields arrive under the documented names.
- RegCheck and CarJam: how they say that there is no such plate. Their documentation doesn't show it, so
  an answer is read as "nothing" by its words (`lib.rs`); any other refusal is a failure, not "nothing".
