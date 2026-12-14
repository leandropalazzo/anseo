# `.githooks/` — Anseo public-repo pre-commit hooks

Plain bash, no `lefthook` / `husky` / npm deps.

## Install (one command)

```sh
bash scripts/install-githooks.sh
```

Equivalent to: `git config core.hooksPath .githooks`. Per-clone, not global.

## What it does

`.githooks/pre-commit` runs against the staged diff:

1. **open-core boundary guard** — fails if any staged path is under a
   `docs-internal/` directory or under `docs/manual/_full-overlay/`. `docs/open-core-boundary.md` marks
   `docs-internal/` as PRIVATE (the `anseo-internal` overlay only); it must never
   be committed to this public repo. The logic lives in
   `scripts/check-no-docs-internal.sh`.

The same script runs in CI (`docs-internal-guard` job in
`.github/workflows/ci.yml`), which is the authoritative gate: a local hook can be
skipped with `git commit --no-verify`, CI cannot.

To unstage an offending path: `git rm -r --cached docs-internal/ docs/manual/_full-overlay/`.
