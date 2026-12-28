#!/usr/bin/env bash
# Validate one SemVer 2.0.0 version without a leading v.
set -euo pipefail
export LC_ALL=C

number='(0|[1-9][0-9]*)'
prerelease="($number|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
build='[0-9A-Za-z-]+'
semver="^${number}\.${number}\.${number}(-${prerelease}(\.${prerelease})*)?(\+${build}(\.${build})*)?$"

if [[ "$#" -ne 1 || ! "${1:-}" =~ $semver ]]; then
  echo "error: expected a SemVer 2.0.0 version without a leading v" >&2
  exit 2
fi
