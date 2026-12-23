# 0074 — Other AI companies' APIs in place of the Claude API

- **Status:** Accepted (the owner asked on 2026-12-23 for OpenRouter "and some other api providers"; which others was left open)
- **Date:** 2026-12-23
- **Related requirements:** AI-017 (new); AI-006, AI-011, NFR-008

## Context
A hosted case ran on the Claude API or on a coding subscription ([ADR-0060](0060-coding-subscriptions-in-place-of-the-claude-api.md)). Both leave out the common case of an API key from another company, billed by the token.

## Decision
- **Four providers:** OpenRouter, which reaches several hundred models of many companies with one key; OpenAI and Google's Gemini directly, for the two other large families of models that read pictures, without a company in between; and Mistral, a European company. Any other model is mostly on OpenRouter.
- **They are entries of the catalogue of ADR-0060**, with its rules: one choice at a time takes the place of the Claude API for every `hosted` case, no fallback, the key sealed in Settings, the `ai` worker does the talking, rounds and not sessions. What sets them apart is `Billing::PerToken`.
- **Dollars count.** The dollar caps and a job's own limit hold as they do for the Claude API. OpenRouter says what each call cost, and that goes in the ledger. For the others the price table counts. The price is entered with the model, filled in from OpenRouter's list, and saved in that table. Only a price under the model's own id counts, not one of a model whose id it starts with, as for Claude: a `-pro` model can cost many times what its namesake does. With a dollar cap and no price, nothing runs. An answer that failed part way counts too where the provider says what it cost.
- **OpenRouter may only pass a request to companies that don't collect it** (`data_collection: deny` in every request). A model that only others run answers with an error that says so.
- **OpenAI is asked over its Responses API**, as ChatGPT is; the others over Chat Completions with the schema in the system text.
- **The reasoning effort steps down.** No list says which efforts a model takes. When a model refuses the one that is set, it is asked again with `high`, then without one.

## Alternatives considered
- **OpenRouter alone:** the least code, but every request then passes through one more company.
- **A field for any address that speaks OpenAI's format:** it covers everything, but each provider differs in errors, billing and reasoning, and an address typed in Settings would let the worker be pointed at any host. It can be added if someone needs a provider that isn't here.
- **Conversations with tools on these APIs:** the models can do it, but the stored conversation is made for Claude's rules on reasoning. Left for a card of its own. Until then, asking in plain words (AI-015) and sessions need the Claude API.

## Consequences
- The prompts were tuned on Claude. The AI eval compares.
- Cost for OpenAI, Gemini and Mistral is counted at the full input price, so a prompt read from their cache makes the ledger show more than the bill.
- Saving a price in Settings saves the caps in force with it, so values from the environment are taken over at that moment.
