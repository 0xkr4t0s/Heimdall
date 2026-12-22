-- Server-side recipes run as one job whose runs are added step by step (ADR-0039, card W2.4).
--
-- The state of the chain (its steps, what the operator chose, the question it waits on) lives on
-- the job, so the transaction that ends a step's last run also stages the next step. Null for every
-- job that isn't a recipe.
ALTER TABLE jobs.job ADD COLUMN recipe_state jsonb;
