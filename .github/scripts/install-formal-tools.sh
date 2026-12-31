#!/usr/bin/env bash
# Provisions pinned Lean 4 (elan v4.5.0 + formal/lean/lean-toolchain) and Specular TLC JARs
# (tla2tools 1.8.0 + CommunityModules-deps 202505152026) with SHA-256 verification on Linux x86_64.
# Exports PATH, TLA2TOOLS_JAR, and COMMUNITY_MODULES_JAR to GITHUB_ENV/GITHUB_PATH when running in CI.
# Usage: bash .github/scripts/install-formal-tools.sh
set -euo pipefail

readonly ELAN_VERSION="v4.5.0"
readonly ELAN_URL="https://github.com/leanprover/elan/releases/download/${ELAN_VERSION}/elan-x86_64-unknown-linux-gnu.tar.gz"
readonly ELAN_SHA256="797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4"

readonly TLA_URL="https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar"
readonly TLA_SHA256="649f217632db06cd5ae2f6e4fc82a0ea0872e6471f7b6b59fe19a3e02db5abdf"

readonly COMM_URL="https://github.com/tlaplus/CommunityModules/releases/download/202505152026/CommunityModules-deps-202505152026.jar"
readonly COMM_SHA256="044e8ecdfbca92d51d7eb4469422c2a7da1fe25dc8ad39c4a90e6622d6da4d99"

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

verify_sha256() {
  local file="$1"
  local expected="$2"
  local actual
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{print $1}')"
  else
    actual="$(shasum -a 256 "$file" | awk '{print $1}')"
  fi
  if [[ "$actual" != "$expected" ]]; then
    printf 'error: SHA-256 mismatch for %s: expected %s, got %s\n' "$file" "$expected" "$actual" >&2
    return 1
  fi
}

download_verified() {
  local url="$1"
  local dest="$2"
  local expected_sha="$3"
  local tmp="${dest}.tmp"
  mkdir -p "$(dirname "$dest")"
  if [[ -f "$dest" ]] && verify_sha256 "$dest" "$expected_sha" 2>/dev/null; then
    return 0
  fi
  curl -fsSL "$url" -o "$tmp"
  verify_sha256 "$tmp" "$expected_sha"
  mv "$tmp" "$dest"
}

if [[ ! -f formal/lean/lean-toolchain ]]; then
  echo "error: formal/lean/lean-toolchain is missing" >&2
  exit 1
fi
lean_toolchain="$(tr -d '[:space:]' <formal/lean/lean-toolchain)"
if [[ -z "$lean_toolchain" ]]; then
  echo "error: formal/lean/lean-toolchain is empty" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

if ! command -v elan >/dev/null 2>&1 && [[ ! -x "$HOME/.elan/bin/elan" ]]; then
  download_verified "$ELAN_URL" "$tmp_dir/elan.tar.gz" "$ELAN_SHA256"
  tar -xzf "$tmp_dir/elan.tar.gz" -C "$tmp_dir"
  "$tmp_dir/elan-init" -y --no-modify-path --default-toolchain none
fi

export PATH="$HOME/.elan/bin:$PATH"
elan toolchain install "$lean_toolchain"
if [[ -n "${GITHUB_PATH:-}" ]]; then
  printf '%s\n' "$HOME/.elan/bin" >>"$GITHUB_PATH"
fi

cache_dir="$HOME/.cache/specular-lite"
tla_jar="$cache_dir/tla2tools-1.8.0.jar"
comm_jar="$cache_dir/CommunityModules-202505152026.jar"
download_verified "$TLA_URL" "$tla_jar" "$TLA_SHA256"
download_verified "$COMM_URL" "$comm_jar" "$COMM_SHA256"

if [[ -n "${GITHUB_ENV:-}" ]]; then
  {
    printf 'TLA2TOOLS_JAR=%s\n' "$tla_jar"
    printf 'COMMUNITY_MODULES_JAR=%s\n' "$comm_jar"
  } >>"$GITHUB_ENV"
fi

echo "install-formal-tools: ok (Lean=$lean_toolchain, TLC=1.8.0, CommunityModules=202505152026)"
