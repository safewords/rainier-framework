#!/usr/bin/env bash
# The frontend's pre-commit gate. It refuses a commit unless
#
#   - every library installed is the one package-lock.json names
#   - lint passes, where the app has one
#   - every unit test and every story passes: rendered in a browser, with no
#     accessibility finding in the light or the dark theme, and no sideways
#     scrolling at 320 px
#   - lines, branches, functions and statements are covered 100 %
#   - the site builds, and Storybook builds when its setup changed
#
# It checks; it does not rewrite the tree. What reaches the main branch is not
# checked again by any pipeline, so never skip it with --no-verify.
#
#     .storybook/kit/pre-commit.sh [directory of the frontend, from the repository's root]
#
# BUILD_CMD changes how the site is built, for one that writes into a backend.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
app="${1:-.}"
# Git tells a hook where the repository is, and from a folder inside a linked
# worktree that is wrong. The index it names is the one being committed: keep it.
if [[ -n "${GIT_INDEX_FILE:-}" && "$GIT_INDEX_FILE" != /* ]]; then
	export GIT_INDEX_FILE="$PWD/$GIT_INDEX_FILE"
fi
unset GIT_DIR GIT_WORK_TREE
cd "$root/$app"

staged() { git diff --cached --name-only --relative --diff-filter=ACDMRT -- "$@"; }
if [[ -z "$(staged . ':(exclude)*.md' ':(exclude)docs')" ]]; then exit 0; fi

step() { printf '\033[1m→ %s\033[0m\n' "$*"; }
ok() { printf '\033[32m✓ %s\033[0m\n' "$*"; }
die() { printf '\033[31m✗ %s\033[0m\n' "$*" >&2; exit 1; }

command -v npm >/dev/null 2>&1 || die "missing required command: npm"
[[ -d node_modules/@storybook/addon-vitest ]] || die "dependencies are missing or old: run npm ci in $app, then commit again"
npm ls --all --silent >/dev/null 2>&1 || die "node_modules is not what package-lock.json names: run npm ci in $app, then commit again"

# The tests read the files on disk, so one left out of the commit would pass here
# and fail everywhere else.
forgotten="$(git ls-files --others --exclude-standard -- .)"
[[ -z "$forgotten" ]] || die "not in this commit: git add these, or ignore them
$forgotten"
changed="$(git diff --name-only --relative -- .)"
[[ -z "$changed" ]] || die "changed since git add: stage these, or put them aside
$changed"

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
quietly() { "$@" >"$log" 2>&1; }
has() { node -e 'process.exit(require("./package.json").scripts?.[process.argv[1]] ? 0 : 1)' "$1"; }

for script in lint lint:i18n typecheck; do
	has "$script" || continue
	step "npm run $script"
	quietly npm run --silent "$script" || { cat "$log"; die "$script failed: the commit is refused"; }
	ok "$script passes"
done

step "npm run coverage (unit tests, stories, accessibility, 100 %)"
if ! quietly npm run --silent coverage; then
	# Vite met a dependency it had not prepared and reloaded the page. It is prepared now.
	if ! grep -q "Vite unexpectedly reloaded" "$log" || ! quietly npm run --silent coverage; then
		cat "$log"
		die "the commit is refused (docs/features/storybook.md says what fails a story)"
	fi
fi
grep -E '^(Statements|Branches|Functions|Lines) ' "$log" || true
ok "every test and story passes, everything is covered"

step "${BUILD_CMD:-npm run build}"
quietly bash -c "${BUILD_CMD:-npm run --silent build}" || { cat "$log"; die "the site does not build: the commit is refused"; }
ok "the site builds"

if [[ -n "$(staged .storybook package.json package-lock.json 'vite.config.*' 'vitest.config.*')" ]]; then
	step "npm run build-storybook"
	quietly npm run --silent build-storybook || { cat "$log"; die "Storybook does not build: the commit is refused"; }
	ok "Storybook builds"
fi
