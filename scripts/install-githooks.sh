#!/usr/bin/env bash
# Point this clone at the tracked .githooks/ directory (per-clone, not global).
set -euo pipefail
ROOT="$(git rev-parse --show-toplevel)"
git -C "$ROOT" config core.hooksPath .githooks
echo "core.hooksPath -> .githooks"
