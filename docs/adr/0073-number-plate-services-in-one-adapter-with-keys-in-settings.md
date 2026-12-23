# 0073 — Number plate services are one adapter, with their keys in Settings and the vehicle only

- **Status:** Accepted (card W2.17)
- **Date:** 2026-12-23
- **Related requirements:** INV-012, UI-015; uses NFR-008, GRAPH-007

## Context
The operator wants to look up a number plate of any country that has a service for it, to enter the services' keys in Settings, and to be told during an investigation that a plate was seen and which service would know it. No service covers every country. A few countries publish their register, a few give a free key on application, and two companies resell data for some 50 countries each. Keys so far came from the environment, except the Anthropic key and the subscriptions.

## Decision
- **One adapter, `inv_plate`, for all services.** The operator has a plate and a country, not a service. It asks the country's services in order: the official register, then national services, then the two that cover many countries. It stops at the first that has the vehicle, so a paid lookup is made only when nothing before it answered. `all_services` asks every one.
- **The list of services is data in `heimdall-core`** (`plates::SERVICES`): countries, what an answer says, what a key costs, where to get one. The adapter, the job runner and the API need the same list, and they are in crates that may not depend on each other.
- **The vehicle, never its keeper.** Services whose answers hold only the vehicle are captured whole. Answers of the others are reduced to named vehicle fields before they are captured, so owners, addresses, comments and postcodes reach neither evidence nor graph. RegCheck isn't used for the eight countries whose answers name the keeper.
- **Keys in Settings, as [ADR-0028](0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)** has it: sealed in `core.setting` as `secret:plate_<service>`, write-only, audited without the value, in the guard's list. No migration. The job runner puts them into the run's config, so a new key holds from the next lookup and the adapter still knows nothing of the database. One that can't be decrypted is not replaced by the environment's.
- **A clue is where a plate is seen.** Both agents already record `licence_plate` clues with the countries they can be from. The API reads the plate out of them, and the investigation's screen offers the lookup, or names the services whose key is missing and links to Settings.
- **Nothing is sent without a click.** A suggestion makes no request. An agent on a case can use `inv_plate` as any other lookup tool, within the plan the operator approved.

## Alternatives considered
- **An adapter per service.** Ten entries in every tool list, and the operator would have to know which country needs which.
- **Keys for every adapter in Settings.** Worth having, and this is built so that it can grow into it, but it touches the start of every adapter: `requires` is read once at start.
- **Detecting plates in every picture with a model of its own.** The agents already read plates when they look at a picture. A detector would add a model to run and find plates in pictures nobody investigates.

## Consequences
- A plate in the graph is `Vehicle.registrationNumber` with `country`, and a pivot (`NumberPlate`) when both are known.
- The formats of seven services come from their documentation. The first lookup with each key has to be checked (the crate's README).
- A new service is an entry in the list, a parser and an endpoint in the manifest.
