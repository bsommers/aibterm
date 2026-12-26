#!/usr/bin/env bash
# Token-cheap, composable, hierarchical verification runner. Prints ONE line; details live in files.
#   scripts/verify.sh                        full: lint, smoke, unit, integration, system, perf, stress, torture, security
#   scripts/verify.sh --quick                fast gate: lint, smoke, unit
#   scripts/verify.sh --tier t1,t2           run all stages in comma-separated tiers (e.g. smoke,unit or perf,stress,torture)
#   scripts/verify.sh --only s1 [s2...]      cherry-pick specific stages (see --list)
#   scripts/verify.sh --match PATTERN        cherry-pick test case/function name pattern (combine with --only or --tier)
#   scripts/verify.sh --failed               re-run only stages that failed last run
#   scripts/verify.sh --list                 list stage<TAB>tier inventory
#   scripts/verify.sh --status               print last one-line result (no run)
#   scripts/verify.sh --report               print markdown report from last run
# Result tree (target/verify/, override with VERIFY_OUT):
#   STATUS            PASS | FAIL            (current run; read this first)
#   last.tsv          stage<TAB>tier<TAB>PASS|FAIL<TAB>secs   (current run)
#   summary.tsv       stage<TAB>tier<TAB>PASS|FAIL<TAB>secs   (cumulative history for --failed)
#   report.md         human-readable hierarchical report (current run + history)
#   junit.xml         JUnit XML summary for current run
#   <stage>/status    PASS|FAIL   <stage>/fail.txt  compact failure excerpt (<=40 lines)
#   <stage>/log       full output (read only if fail.txt is not enough)
# Exit code: 0 all pass, 1 any fail, 2 usage.
set -uo pipefail
cd "$(dirname "$0")/.."
OUT="${VERIFY_OUT:-target/verify}"
mkdir -p "$OUT"
PYTHON_BIN="${PYTHON:-$(command -v python3 2>/dev/null || command -v python 2>/dev/null || echo python3)}"

TIERS=(lint smoke unit integration system perf stress torture security)

# Emit "stage<TAB>tier" pairs. Auto-discovers tests/<tier>/* and top-level tests/*.
all_stages() {
  if [ -f Cargo.toml ]; then
    echo -e "fmt\tlint"
  fi
  echo -e "lint\tlint"
  if [ -f Cargo.toml ]; then
    echo -e "unit\tunit"
    # Crate-level integration tests (virtual workspace has no root [[test]])
    echo -e "integration:daemon_roundtrip\tintegration"
    echo -e "integration:journal_recovery\tintegration"
    echo -e "integration:ops_diagnostics\tintegration"
    echo -e "integration:shim_tests\tintegration"
    echo -e "integration:shim_survival\tintegration"
    echo -e "smoke:smoke_core\tsmoke"
  fi
  local t f b
  for t in smoke unit integration system perf stress torture security; do
    if [ -d "tests/$t" ]; then
      for f in "tests/$t"/test_*.py "tests/$t"/*_test.py "tests/$t"/*.rs "tests/$t"/*.test.ts "tests/$t"/*.test.js "tests/$t"/*.bats; do
        [ -e "$f" ] || continue
        b=$(basename "$f"); b="${b%.*}"
        echo -e "${t}:${b}\t${t}"
      done
    fi
  done
  for f in tests/*.rs tests/test_*.py tests/*.bats; do
    [ -e "$f" ] || continue
    b=$(basename "$f"); b="${b%.*}"
    echo -e "integration:${b}\tintegration"
  done
}

stage_tier() {
  all_stages | awk -F'\t' -v s="$1" '$1==s{print $2}'
}

stage_exists() {
  local s="$1" tier="${1%%:*}" name="${1#*:}"
  if [ -f Cargo.toml ]; then
    case "$s" in
      fmt|lint|unit|smoke:smoke_core|integration:daemon_roundtrip|integration:journal_recovery|integration:ops_diagnostics|integration:shim_tests|integration:shim_survival|unit:test_docs_assets) return 0 ;;
      *:*)
        [ -f "tests/$tier/$name.py" ] || [ -f "tests/$tier/$name.rs" ] || [ -f "tests/$name.rs" ]
        return $? ;;
      *) return 1 ;;
    esac
  elif [ -f pyproject.toml ] || [ -d tests ]; then
    case "$s" in
      lint|unit) return 0 ;;
      *:*) ls "tests/$tier/$name".* "tests/$name".* >/dev/null 2>&1; return $? ;;
      *) return 1 ;;
    esac
  else
    return 1
  fi
}

run_stage() {
  local s="$1" m="${2:-}"
  local tier="${s%%:*}" name="${s#*:}"
  local -a cmd=()
  if [ -f Cargo.toml ]; then
    case "$s" in
      fmt) cmd=(cargo fmt --check) ;;
      lint) cmd=(cargo clippy -q --workspace --all-targets -- -D warnings) ;;
      unit)
        cmd=(cargo test -q --workspace --lib --bins --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      smoke:smoke_core)
        cmd=(cargo test -q -p aibterm-core --test smoke_core --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      integration:daemon_roundtrip)
        cmd=(cargo test -q -p aibterm-daemon --test daemon_roundtrip --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      integration:journal_recovery)
        cmd=(cargo test -q -p aibterm-daemon --test journal_recovery --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      integration:ops_diagnostics)
        cmd=(cargo test -q -p aibterm-daemon --test ops_diagnostics --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      integration:shim_tests)
        cmd=(cargo test -q -p aibterm-shim --test shim_tests --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      integration:shim_survival)
        cargo build -q -p aibterm-shim || return $?
        cmd=(cargo test -q -p aibterm-daemon --test shim_survival --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      unit:test_docs_assets)
        cmd=("$PYTHON_BIN" -m pytest -q tests/unit/test_docs_assets.py)
        [ -n "$m" ] && cmd+=(-k "$m")
        ;;
      *:*)
        if [ -f "tests/$tier/$name.py" ]; then
          cmd=("$PYTHON_BIN" -m pytest -q "tests/$tier/$name.py")
          [ -n "$m" ] && cmd+=(-k "$m")
        else
          cmd=(cargo test -q --test "$name" --no-fail-fast)
          [ -n "$m" ] && cmd+=(-- "$m")
        fi
        ;;
      *) return 2 ;;
    esac
  elif [ -f pyproject.toml ] || [ -d tests ]; then
    case "$s" in
      lint)
        if command -v ruff >/dev/null 2>&1; then
          cmd=(ruff check .)
        else
          cmd=("$PYTHON_BIN" -m compileall -q src)
        fi
        ;;
      unit)
        cmd=(pytest -q -rs tests/unit)
        [ -n "$m" ] && cmd+=(-k "$m")
        ;;
      *:*)
        local target
        target=$(ls "tests/$tier/$name".* "tests/$name".* 2>/dev/null | head -n1)
        [ -n "$target" ] || return 2
        cmd=(pytest -q -rs "$target")
        [ -n "$m" ] && cmd+=(-k "$m")
        ;;
      *) return 2 ;;
    esac
  else
    return 2
  fi
  "${cmd[@]}"
}

line_for_file() {
  local file="$1"
  [ -f "$file" ] || { echo "NORUN"; return; }
  local n p f secs
  n=$(wc -l <"$file" | tr -d ' '); f=$(grep -c $'\tFAIL\t' "$file" || true); p=$((n-f))
  secs=$(awk -F'\t' '{s+=$4} END{print s+0}' "$file")
  if [ "$f" -eq 0 ]; then echo "PASS $p/$n ${secs}s"
  else echo "FAIL $f/$n: $(awk -F'\t' '$3=="FAIL"{printf "%s ",$1}' "$file")-> $OUT/<stage>/fail.txt"; fi
}

line() {
  if [ -f "$OUT/last.tsv" ]; then
    line_for_file "$OUT/last.tsv"
  else
    line_for_file "$OUT/summary.tsv"
  fi
}

write_reports() {
  [ -f "$OUT/last.tsv" ] || return
  local status_line history_line
  status_line=$(line_for_file "$OUT/last.tsv")
  {
    echo "# Verification Report"
    echo ""
    echo "**Result (current run):** \`$status_line\`"
    echo ""
    echo "| Stage | Tier | Status | Time (s) | Log / Failure Excerpt |"
    echo "|---|---|---|---|---|"
    awk -F'\t' -v out="$OUT" '{
      s = $1; gsub(/:/, "_", s)
      ref = ($3 == "FAIL") ? out "/" s "/fail.txt" : out "/" s "/log"
      printf "| `%s` | `%s` | **%s** | %ss | `%s` |\n", $1, $2, $3, $4, ref
    }' "$OUT/last.tsv"
    if [ -f "$OUT/summary.tsv" ] && ! cmp -s "$OUT/last.tsv" "$OUT/summary.tsv"; then
      history_line=$(line_for_file "$OUT/summary.tsv")
      echo ""
      echo "## Cumulative History"
      echo ""
      echo "**History:** \`$history_line\`"
      echo ""
      echo "| Stage | Tier | Status | Time (s) | Log / Failure Excerpt |"
      echo "|---|---|---|---|---|"
      awk -F'\t' -v out="$OUT" '{
        s = $1; gsub(/:/, "_", s)
        ref = ($3 == "FAIL") ? out "/" s "/fail.txt" : out "/" s "/log"
        printf "| `%s` | `%s` | **%s** | %ss | `%s` |\n", $1, $2, $3, $4, ref
      }' "$OUT/summary.tsv"
    fi
  } >"$OUT/report.md"

  local n f secs
  n=$(wc -l <"$OUT/last.tsv" | tr -d ' '); f=$(grep -c $'\tFAIL\t' "$OUT/last.tsv" || true)
  secs=$(awk -F'\t' '{s+=$4} END{print s+0}' "$OUT/last.tsv")
  {
    echo "<?xml version=\"1.0\" encoding=\"UTF-8\"?>"
    echo "<testsuites tests=\"$n\" failures=\"$f\" time=\"$secs\">"
    echo "  <testsuite name=\"verify\" tests=\"$n\" failures=\"$f\" time=\"$secs\">"
    while IFS=$'\t' read -r stg tr st sc; do
      echo "    <testcase name=\"$stg\" classname=\"$tr\" time=\"$sc\">"
      if [ "$st" = "FAIL" ]; then
        echo "      <failure message=\"stage $stg failed\"><![CDATA[$(cat "$OUT/${stg//:/_}/fail.txt" 2>/dev/null)]]></failure>"
      fi
      echo "    </testcase>"
    done <"$OUT/last.tsv"
    echo "  </testsuite>"
    echo "</testsuites>"
  } >"$OUT/junit.xml"
}

mode=full; stages=(); tiers_csv=""; match_pat=""
while [ $# -gt 0 ]; do
  case "$1" in
    --quick)  mode=tier; tiers_csv="lint,smoke,unit"; shift ;;
    --tier)   mode=tier; tiers_csv="${2:-}"; shift 2 ;;
    --failed) mode=failed; shift ;;
    --list)   all_stages; exit 0 ;;
    --status) line; exit 0 ;;
    --report) [ -f "$OUT/report.md" ] && cat "$OUT/report.md" || line; exit 0 ;;
    --match)  match_pat="${2:-}"; shift 2 ;;
    --only)   mode=only; shift
              while [ $# -gt 0 ] && [[ "$1" != --* ]]; do stages+=("$1"); shift; done ;;
    *)        sed -n '2,18p' "$0"; exit 2 ;;
  esac
done

case $mode in
  full)
    while IFS= read -r line_stg; do [ -n "$line_stg" ] && stages+=("$line_stg"); done < <(all_stages | cut -f1) ;;
  tier)
    while IFS= read -r line_stg; do [ -n "$line_stg" ] && stages+=("$line_stg"); done < <(all_stages | awk -F'\t' -v tl=",$tiers_csv," 'index(tl, ","$2",")>0{print $1}') ;;
  failed)
    while IFS= read -r line_stg; do [ -n "$line_stg" ] && stages+=("$line_stg"); done < <(awk -F'\t' '$3=="FAIL"{print $1}' "$OUT/summary.tsv" 2>/dev/null)
    [ ${#stages[@]} -eq 0 ] && { echo "PASS nothing-failed"; exit 0; } ;;
esac

[ ${#stages[@]} -eq 0 ] && { echo "no stages matched (try --list)"; exit 2; }

new=$(mktemp)
for s in "${stages[@]}"; do
  stage_exists "$s" || { echo "unknown stage: $s (try --list)"; rm -f "$new"; exit 2; }
  tr=$(stage_tier "$s"); [ -z "$tr" ] && tr="${s%%:*}"
  d="$OUT/${s//:/_}"; rm -rf "$d"; mkdir -p "$d"
  t0=$SECONDS
  if run_stage "$s" "$match_pat" >"$d/log" 2>&1; then st=PASS; else st=FAIL; fi
  echo "$st" >"$d/status"
  if [ "$st" = FAIL ]; then
    { grep -E '^(error|warning|FAIL|FAILED|E   )(\[|:| )|panicked at|^test .* FAILED|^failures:|^--- FAIL:|^AssertionError' "$d/log" || tail -n 25 "$d/log"; } \
      | awk '!seen[$0]++' | head -40 >"$d/fail.txt"
  fi
  if [ "$st" = FAIL ] && [ "${GITHUB_ACTIONS:-}" = true ]; then
    echo "Failed stage $s" >&2
    tail -n 60 "$d/log" >&2
  fi
  printf '%s\t%s\t%s\t%s\n' "$s" "$tr" "$st" $((SECONDS-t0)) >>"$new"
done

sort -u -k1,1 "$new" >"$OUT/last.tsv"
if [ "$mode" = full ] || [ ! -f "$OUT/summary.tsv" ]; then
  cp "$OUT/last.tsv" "$OUT/summary.tsv"
else
  { grep -vFf <(printf '%s\t\n' "${stages[@]}") "$OUT/summary.tsv" 2>/dev/null || true; cat "$new"; } | sort -u -k1,1 >"$OUT/summary.tsv.tmp"
  mv "$OUT/summary.tsv.tmp" "$OUT/summary.tsv"
fi
rm -f "$new"
write_reports
r=$(line_for_file "$OUT/last.tsv"); echo "${r%% *}" >"$OUT/STATUS"; echo "$r"
[ "${r%% *}" = PASS ]
