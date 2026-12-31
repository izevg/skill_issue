#!/usr/bin/env bash
# Builds the documentation site into target/site/book (the directory GitHub Pages publishes).
# Usage: bash .github/scripts/build-site.sh [--serve]
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
site=.github/scripts/site.py

python3 -I "$site" assemble
mdbook build target/site
python3 -I "$site" finish
python3 -I "$site" check

echo "site built: target/site/book"
if [[ "${1:-}" == "--serve" ]]; then
  cd target/site/book
  exec python3 -m http.server 8000
fi
