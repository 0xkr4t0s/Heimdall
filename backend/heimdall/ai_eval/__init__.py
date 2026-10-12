"""The AI evaluation (08 §6, AI-007): how well extraction does on a fixed corpus.

`corpus` loads the documents in `tests/ai_eval/corpus/` and what a correct extraction finds in each,
`score` compares the model's answers with them (entity and relation precision and recall, citation
validity) and checks the merge gate, and `run` asks a provider about every document the way
`ai_extract` does. `heimdall ai-eval` (or `scripts/ai_eval.py`) runs it.
"""
