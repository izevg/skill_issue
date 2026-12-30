#!/usr/bin/env bash
# Runs SANY syntax parsing, exhaustive positive TLC model checks, and
# negative-control fault checks for all Specular TLA+ specifications under
# formal/specular/. Temporary TLC state directories and logs live in a mktemp
# workspace so the repository stays clean.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/skill-issue-tlc.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

abs_path() {
  local path="$1"
  local dir base
  dir="$(cd "$(dirname "$path")" && pwd)"
  base="$(basename "$path")"
  printf '%s/%s\n' "$dir" "$base"
}

find_java() {
  if command -v mise >/dev/null 2>&1; then
    local java_home
    java_home="$(mise where java@temurin-21 2>/dev/null || true)"
    if [[ -n "$java_home" && -x "$java_home/bin/java" ]]; then
      printf '%s\n' "$java_home/bin/java"
      return 0
    fi
  fi
  if command -v java >/dev/null 2>&1; then
    command -v java
    return 0
  fi
  echo "error: JDK 21+ not found (checked mise java@temurin-21 and PATH)" >&2
  return 1
}

find_tla_jar() {
  local candidates=(
    "${TLA2TOOLS_JAR:-}"
    "$HOME/.cache/specular-lite/tla2tools-1.8.0.jar"
  )
  local runtime_jar
  for runtime_jar in "$HOME"/.specular/runtime/*/lib/tla2tools.jar; do
    [[ -f "$runtime_jar" ]] && candidates+=("$runtime_jar")
  done
  local candidate
  for candidate in "${candidates[@]}"; do
    if [[ -n "$candidate" && -f "$candidate" ]]; then
      abs_path "$candidate"
      return 0
    fi
  done
  echo "error: tla2tools.jar not found (set TLA2TOOLS_JAR or populate ~/.cache/specular-lite)" >&2
  return 1
}

find_community_jar() {
  local candidates=(
    "${COMMUNITY_MODULES_JAR:-}"
    "$HOME/.cache/specular-lite/CommunityModules-202505152026.jar"
  )
  local runtime_jar
  for runtime_jar in "$HOME"/.specular/runtime/*/lib/CommunityModules-deps.jar; do
    [[ -f "$runtime_jar" ]] && candidates+=("$runtime_jar")
  done
  local candidate
  for candidate in "${candidates[@]}"; do
    if [[ -n "$candidate" && -f "$candidate" ]]; then
      abs_path "$candidate"
      return 0
    fi
  done
  return 1
}

JAVA_BIN="$(find_java)"
TLA_JAR="$(find_tla_jar)"
CLASSPATH="$TLA_JAR"
if COMMUNITY_JAR="$(find_community_jar)"; then
  CLASSPATH="$TLA_JAR:$COMMUNITY_JAR"
fi

echo "Using Java: $JAVA_BIN"
echo "Using TLC:  $TLA_JAR"

run_sany() {
  local dir="$1"
  local module="$2"
  local log="$TMP_DIR/${module}.sany.log"
  echo "[SANY] $module"
  if ! (cd "$dir" && "$JAVA_BIN" -cp "$CLASSPATH" tla2sany.SANY "${module}.tla") >"$log" 2>&1; then
    cat "$log" >&2
    echo "error: SANY failed for ${module}.tla" >&2
    return 1
  fi
  if grep -qE "Semantic errors:|Parse Error|\*\*\* Errors:|Aborting" "$log"; then
    cat "$log" >&2
    echo "error: SANY reported errors for ${module}.tla" >&2
    return 1
  fi
}

run_tlc_positive() {
  local dir="$1"
  local module="$2"
  local cfg="$3"
  local log="$TMP_DIR/${cfg}.log"
  local metadir="$TMP_DIR/states-${cfg}"
  mkdir -p "$metadir"
  echo "[TLC+] $module ($cfg)"
  if ! (cd "$dir" && "$JAVA_BIN" -XX:+UseParallelGC -cp "$CLASSPATH" tlc2.TLC \
    -workers auto \
    -noGenerateSpecTE \
    -metadir "$metadir" \
    -config "$cfg" \
    "${module}.tla") >"$log" 2>&1; then
    cat "$log" >&2
    echo "error: positive TLC check failed for ${module} (${cfg})" >&2
    return 1
  fi
  if ! grep -Fxq "Model checking completed. No error has been found." "$log"; then
    cat "$log" >&2
    echo "error: TLC did not report clean completion for ${module} (${cfg})" >&2
    return 1
  fi
  if grep -qE "Error:|Invariant .* is violated|Deadlock reached" "$log"; then
    cat "$log" >&2
    echo "error: TLC reported error or violation for ${module} (${cfg})" >&2
    return 1
  fi
  local summary
  summary="$(grep -E "states generated, .* distinct states found, 0 states left on queue\.$" "$log" | tail -n 1 || true)"
  local distinct
  distinct="$(printf '%s\n' "$summary" | sed -nE 's/.*generated, ([0-9]+) distinct states found, 0 states left on queue\./\1/p')"
  if [[ -z "$distinct" || "$distinct" -le 0 ]]; then
    cat "$log" >&2
    echo "error: TLC did not complete with >0 distinct states and 0 queued for ${module} (${cfg})" >&2
    return 1
  fi
  echo "  ok: $summary"
}

run_tlc_fault() {
  local dir="$1"
  local module="$2"
  local cfg="$3"
  local expected_inv="$4"
  local log="$TMP_DIR/${cfg}.log"
  local metadir="$TMP_DIR/states-${cfg}"
  mkdir -p "$metadir"
  echo "[TLC-] $module ($cfg) [expect invariant: $expected_inv]"
  local status=0
  (cd "$dir" && "$JAVA_BIN" -XX:+UseParallelGC -cp "$CLASSPATH" tlc2.TLC \
    -workers auto \
    -noGenerateSpecTE \
    -metadir "$metadir" \
    -config "$cfg" \
    "${module}.tla") >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 12 ]]; then
    cat "$log" >&2
    echo "error: negative-control ${cfg} exited ${status} (expected 12 for invariant violation)" >&2
    return 1
  fi
  if ! grep -Fxq "Error: Invariant ${expected_inv} is violated." "$log"; then
    cat "$log" >&2
    echo "error: negative-control ${cfg} did not fail with expected invariant ${expected_inv}" >&2
    return 1
  fi
  echo "  ok (caught): Error: Invariant ${expected_inv} is violated. (exit 12)"
}

MODELS=(
  "session:SessionDelivery:SessionDelivery.cfg:SessionDeliveryFault.cfg:StaleNeverDelivers"
  "breaker:CircuitBreakerLease:CircuitBreakerLease.cfg:CircuitBreakerLeaseFault.cfg:ExpiredOwnerNeverCommits"
  "patch:GuardedPatch:GuardedPatch.cfg:GuardedPatchFault.cfg:MutualExclusionUnderLock"
  "governor:InvocationGovernor:InvocationGovernor.cfg:InvocationGovernorStaleDebitFault.cfg:BudgetNeverOvershoots"
  "retrieval:CatalogSnapshotFence:CatalogSnapshotFence.cfg:CatalogSnapshotFenceFault.cfg:SnapshotConsistent"
  "governance:AliasOverlayGovernance:AliasOverlayGovernance.cfg:AliasOverlayGovernanceFault.cfg:StaleOrAmbiguousNeverActive"
  "lexical:LexicalVersionInvariance:LexicalVersionInvariance.cfg:LexicalVersionInvarianceDeliveryFault.cfg:DeliveryIdentityInvariantOnAnalyzerBump"
)

for entry in "${MODELS[@]}"; do
  IFS=':' read -r subdir module pos_cfg fault_cfg expected_inv <<<"$entry"
  dir="$SCRIPT_DIR/$subdir"
  run_sany "$dir" "$module"
  run_tlc_positive "$dir" "$module" "$pos_cfg"
  run_tlc_fault "$dir" "$module" "$fault_cfg" "$expected_inv"
done

run_tlc_fault "$SCRIPT_DIR/retrieval" CatalogSnapshotFence CatalogSnapshotLexicalFault.cfg SnapshotConsistent
run_tlc_positive "$SCRIPT_DIR/session" SessionDelivery SessionDeliveryVersions.cfg
run_tlc_fault "$SCRIPT_DIR/breaker" CircuitBreakerLease CircuitBreakerLeaseStaleSend.cfg ProbeSendHasCurrentOwner
run_tlc_fault "$SCRIPT_DIR/governor" InvocationGovernor InvocationGovernorFilteredReadFault.cfg FilteredReadNeverDelivers
run_tlc_fault "$SCRIPT_DIR/governance" AliasOverlayGovernance AliasOverlayGovernanceDeliveryFault.cfg DeliveryIdentityPreservedOnAliasOnly
run_tlc_fault "$SCRIPT_DIR/lexical" LexicalVersionInvariance LexicalVersionInvarianceDriftFault.cfg TopicDriftInvariantToRetrievalArms

echo "All Specular TLA+ models passed SANY, positive TLC, and negative-control fault checks."
