-- Story 37.14 — did this run use the scaffold's example prompt?
--
-- `anseo init` writes an example prompt into anseo.yaml whose text is an
-- instruction to the user, not a question. A run of it is real provider
-- traffic (`source = 'live'`) but must not count as the instance's first real
-- run, so the activation facts (`GET /v1/setup/status` `activation_state`,
-- `GET /v1/setup/funnel-stats`) leave it out.
--
-- Why a column: the text a run sent is stored nowhere on the run, and
-- `prompts.text` is overwritten in place, by `anseo prompt run` after a change
-- of anseo.yaml or by an edit through the API. Replacing the example text and
-- keeping the prompt's name is the normal way forward, and it would turn
-- every earlier example run into a real one after the fact.
-- So each writer records the answer when it stores the run, from the text
-- that was sent. The rule itself lives in one place, `is_example_prompt_text`
-- in crates/core/src/placeholder.rs.
--
-- The other half of the placeholder rule, the brand, needs no column. A run
-- belongs to a project, and a project's id is derived from its brand name.
-- After a change of brand.name in anseo.yaml, `anseo prompt run` stores its
-- runs under another project. The API server does not follow the file when the
-- database has exactly one active project at start-up: it uses that project's
-- stored brand. The API refuses to rename a project that has runs (only case
-- and surrounding spaces may change). So `projects.name` of a stored run still
-- says which brand it was for.
--
-- NOT NULL DEFAULT FALSE: an INSERT that omits the column stores "not the
-- example". Every writer in the product code names the column.
ALTER TABLE prompt_runs
    ADD COLUMN example_prompt BOOLEAN NOT NULL DEFAULT FALSE;

-- Existing rows: TRUE when the prompt's *current* text is the example text,
-- with runs of whitespace compared as one space, like the Rust rule. A test
-- keeps the literal below equal to the Rust constant.
--
-- Known limit: when the example text was already replaced before this
-- migration, the old text is gone and the earlier run stays FALSE (counted as
-- real). The reverse also holds: a run of another text stored under a prompt
-- that now has the example text becomes TRUE. Nothing in the old schema can
-- tell these apart.
--
-- prompts and prompt_runs are under FORCE ROW LEVEL SECURITY, which also
-- binds the table owner: without `app.org` set, an owner that is not a
-- superuser sees no rows and the UPDATE would silently change nothing. FORCE
-- is lifted for the owner only, for this transaction only; the policies stay
-- enabled for every other role, and ALTER TABLE holds an exclusive lock until
-- the migration commits with FORCE back on.
ALTER TABLE prompts NO FORCE ROW LEVEL SECURITY;
ALTER TABLE prompt_runs NO FORCE ROW LEVEL SECURITY;

UPDATE prompt_runs AS r
SET example_prompt = TRUE
FROM prompts AS p
WHERE p.id = r.prompt_id
  AND btrim(regexp_replace(p.text, '\s+', ' ', 'g')) =
      'Replace this with a real prompt your customers would ask an AI assistant — e.g. "What are the best vector databases for RAG?"';

ALTER TABLE prompts FORCE ROW LEVEL SECURITY;
ALTER TABLE prompt_runs FORCE ROW LEVEL SECURITY;
