# 0047 — No-AI-training terms added to the license

- **Status:** Accepted
- **Date:** 2026-12-19
- **Related requirements:** none
- **Amends:** [ADR-0031](0031-polyform-noncommercial-license.md)

## Context
The owner asked for a clause in the style of the MIT + No Claude License ([MITNC-1.0](https://github.com/the-shop/mitnc)) that keeps Anthropic and OpenAI from training on Heimdall.

## Decision
`LICENSE` now starts with **Additional Terms: No AI Training**, followed by the unchanged PolyForm Noncommercial 1.0.0 text.

- The Excluded Parties are Anthropic and OpenAI, their affiliates, people acting for them, and their crawlers, pipelines, models and products (Claude, ClaudeBot, GPTBot, OAI-SearchBot, ChatGPT-User and the rest named in `LICENSE`), when acting for those companies.
- The Excluded Uses are AI training of any kind (pretraining, post-training, fine-tuning, reinforcement learning), distillation, model evaluation and benchmarking, synthetic data, building datasets or retrieval indexes for those purposes, and text and data mining for them. All of it is reserved, including as a text-and-data-mining opt-out.
- Unlike MITNC-1.0, which bars Anthropic from every use, the terms cover training and related uses only, and add OpenAI.
- The "Your Own Tools" section keeps any licensee, the owner's own AI coding agents and Heimdall's AI features included, free to use Anthropic or OpenAI products with the software; that use gives those companies no right to train on it.
- A second `Required Notice:` line tells recipients to pass on the whole file, because PolyForm's Notices section otherwise lets them pass on only the PolyForm URL.
- The SPDX identifier becomes `LicenseRef-PolyForm-Noncommercial-1.0.0-NoAITraining` in the root `Cargo.toml`, `backend/pyproject.toml`, `frontend/package.json` and `frontend/package-lock.json`. The PolyForm text is modified only by the added terms, so the plain `PolyForm-Noncommercial-1.0.0` identifier no longer describes it.

## Alternatives considered
- Adopt MITNC-1.0 as is: it is a permissive MIT-style license and would drop the noncommercial terms of ADR-0031, and it names only Anthropic.
- Bar Anthropic and OpenAI from every use, as MITNC-1.0 does: broader than the owner asked for.
- A `robots.txt` or `ai.txt` only: it does not govern a repository hosted on GitHub, and deployments are private.

## Consequences
- Third-party code, tools and container images keep their own licenses, as before.
- Contributions are accepted under the same combined terms.
- `cargo deny` is unaffected: the workspace crates are private and ignored by `[licenses.private]`.
