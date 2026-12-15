#!/usr/bin/env bash
set -euo pipefail

REPO_URL="${REPO_URL:-https://github.com/0xEGUEN/kei-archive-bot.git}"
BRANCH="${BRANCH:-main}"

if [[ ! -d .git ]]; then
  echo "[Setup] Initializing git repository from ${REPO_URL} (${BRANCH})..."
  git init
  git checkout -B "${BRANCH}"
  git remote add origin "${REPO_URL}"
  if ! git fetch --depth 1 origin "${BRANCH}"; then
    echo "[Setup] Initial git fetch failed, cleaning up incomplete .git..."
    rm -rf .git
    exit 1
  fi
  git reset --hard "origin/${BRANCH}"
  git branch --set-upstream-to="origin/${BRANCH}" "${BRANCH}" || true
else
  if [[ "${AUTO_UPDATE:-1}" == "1" ]]; then
    echo "[Setup] Pulling latest changes from origin/${BRANCH}..."
    if ! git pull --ff-only origin "${BRANCH}"; then
      echo "[Setup] Fast-forward pull failed, trying fetch + reset..."
      if git fetch origin "${BRANCH}"; then
        git reset --hard "origin/${BRANCH}"
      else
        echo "[Setup] Warning: GitHub unreachable; continuing with local copy..."
      fi
    fi
  fi
fi

echo "[Bot] Building lightweight launcher..."
cargo build --release
exec ./target/release/kei-launcher
