#!/usr/bin/env bash
set -euo pipefail

REPO_URL="${REPO_URL:-https://github.com/0xEGUEN/kei-archive-bot.git}"
BRANCH="${BRANCH:-main}"

if [[ ! -d .git ]]; then
  echo "[Setup] Initializing git repository from ${REPO_URL} (${BRANCH})..."
  git init
  git checkout -B "${BRANCH}"
  git remote add origin "${REPO_URL}"
  git fetch --depth 1 origin "${BRANCH}"
  git reset --hard "origin/${BRANCH}"
  git branch --set-upstream-to="origin/${BRANCH}" "${BRANCH}" || true
else
  if [[ "${AUTO_UPDATE:-1}" == "1" ]]; then
    echo "[Setup] Pulling latest changes from origin/${BRANCH}..."
    git pull --ff-only origin "${BRANCH}" || {
      echo "[Setup] Fast-forward pull failed, resetting tracked files to origin/${BRANCH}..."
      git fetch origin "${BRANCH}"
      git reset --hard "origin/${BRANCH}"
    }
  fi
fi

echo "[Bot] Starting with cargo run --release..."
exec cargo run --release
