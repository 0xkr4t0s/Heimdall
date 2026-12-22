# 0060 — Coding subscriptions in place of the Claude API

- **Status:** Accepted (the owner asked for it on 2026-12-22, override included)
- **Date:** 2026-12-22
- **Related requirements:** AI-014 (new); AI-006, AI-011, NFR-008

## Context
AI runs need a Claude API key, billed per token, or a local model. Many people already pay for a coding plan that includes strong models. Some providers offer such plans to other apps, some don't say, and some say no.

## Decision
- **One plan at a time takes the place of the Claude API.** A case's `hosted` policy then means that plan, so no case needs changing, and `local_only` and `disabled` mean what they did.
- **No fallback.** A plan that is chosen and can't be used stops AI runs. Falling back would send a case's material to a company the operator didn't pick.
- **Only the provider's own way in.** ChatGPT through its documented sign-in for locally hosted apps; OpenCode Go, MiniMax, Kimi, GLM and Qwen with the key they give subscribers. Heimdall names itself in every request, never uses another app's identity, and doesn't work around a provider's block. A plan that can be reached no other way is left out, which is why Gemini isn't there.
- **The provider's words are in the app.** Each plan is marked allowed, unclear or ruled out, with a quote and a link. For the last two, a key is saved only with the operator's acceptance, which the audit log records. This is the override.
- **Three run through the provider's own program** (card S2): Claude Code, GitHub Copilot and Grok, unmodified, each in a sealed container of the local helper (ADR-0062), with the operator's sign-in in a volume of its own on their computer. Heimdall never holds that sign-in, only notes that there is one. The program gets one question at a time, with its own tools off.
- **The worker does the talking**, for the plans it reaches itself. The routes hand a task over Redis to the `ai` worker (sign-in, sign-out, model list) and wait; no code, token or key passes through Redis. Credentials are sealed in `core.setting` as the Anthropic key is (ADR-0028), so there is no migration.
- **Tokens count, dollars don't.** The ledger records a plan's tokens at no cost. Token caps apply; dollar caps can't.
- **For the other three the API does,** because the helper's connection ends there. The worker's question goes to it over Redis, sealed under `HEIMDALL_SECRETS_KEY`, and only the action `ask` is passed on. Signing in and out and the model list go from Settings straight to the helper.
- **Rounds, not sessions.** Plans answer single prompts, so investigations run in rounds, as with Ollama. The operator says whether the model reads pictures, because most providers' lists don't.

## Alternatives considered
- **A policy per plan on each case:** more control, but every case and every AI task would have to know the plans. It can be added if someone runs two at once.
- **Falling back to the Claude API when a plan's limit is reached:** convenient, but it changes who sees the material without asking.
- **Running each provider's command-line tool for all of them:** needed for Claude Code, Copilot and Grok, and it needs a program on the operator's computer (ADR-0062). The other plans work without one.

## Consequences
- Answers come from other models than the prompts were tuned on. The AI eval compares them.
- A provider can change its rules or its API. The catalogue's quotes carry a link and have to be read again when a plan stops working.
- With Claude Code, Copilot or Grok chosen, AI runs need the operator's computer on and its helper running. Each question starts a container, which adds a few seconds.
- The provider's program adds words of its own to a question where it can't be told not to, so answers can differ from the same model over its API.
