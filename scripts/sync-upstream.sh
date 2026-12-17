#!/usr/bin/env bash
# Keep this fork's `main` fast-forwarded to upstream x86sim/x86sim and rebase
# the `mobile-runner` branch cleanly onto the latest upstream main.
set -euo pipefail

UPSTREAM_URL=${UPSTREAM_URL:-https://github.com/x86sim/x86sim.git}
BASE_BRANCH=${BASE_BRANCH:-main}
FEATURE_BRANCH=${FEATURE_BRANCH:-mobile-runner}
PUSH=${PUSH:-0}

if ! git remote get-url upstream >/dev/null 2>&1; then
  git remote add upstream "$UPSTREAM_URL"
fi

if [[ -n "$(git status --porcelain)" ]]; then
  echo "Working tree has uncommitted changes; commit or stash first." >&2
  exit 1
fi

echo "Fetching upstream ($UPSTREAM_URL)..."
git fetch upstream --tags

echo "Fast-forwarding $BASE_BRANCH to upstream/$BASE_BRANCH..."
git checkout "$BASE_BRANCH"
git merge --ff-only "upstream/$BASE_BRANCH"

echo "Rebasing $FEATURE_BRANCH onto $BASE_BRANCH..."
git checkout "$FEATURE_BRANCH"
git rebase "$BASE_BRANCH"

if [[ "$PUSH" == "1" ]]; then
  echo "Pushing $BASE_BRANCH and $FEATURE_BRANCH to origin..."
  git push origin "$BASE_BRANCH" --tags
  git push --force-with-lease origin "$FEATURE_BRANCH"
else
  echo "Sync complete locally. Re-run with PUSH=1 to push to origin."
fi
