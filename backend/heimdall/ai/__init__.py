"""LLM assistance (ADR-0010, AI-006): providers, versioned prompts and the per-case `llm_policy`.

AI tasks get a provider from `Providers.for_policy(case.llm_policy)`, render a prompt with
`prompts.render`, and store the returned `Provenance` next to whatever they produce (AI-002).
"""
