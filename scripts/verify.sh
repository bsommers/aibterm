#!/usr/bin/env bash
# Token-cheap, composable, hierarchical verification runner. Prints ONE line; details live in files.
#   scripts/verify.sh                        full: lint, smoke, unit, integration, system, perf, stress, torture, security
#   scripts/verify.sh --quick                fast gate: lint, smoke, unit
#   scripts/verify.sh --tier t1,t2           run all stages in comma-separated tiers (e.g. smoke,unit or perf,stress,torture)
#   scripts/verify.sh --only s1 [s2...]      cherry-pick specific stages (see --list)
#   scripts/verify.sh --match PATTERN        cherry-pick test case/function name pattern (combine with --only or --tier)
#   scripts/verify.sh --failed               re-run the stages recorded as failed in summary.tsv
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
# Exit code: 0 all pass, 1 any fail, 2 usage (unknown stage or tier, --failed with no previous run).
# With --match, a cargo test stage in which the pattern selected no test fails.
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
    # Crate-level test files, crates/<crate>/tests/<name>.rs (the virtual workspace has no root
    # [[test]]): smoke_* is the smoke tier, the rest integration. perf_* files hold ignored
    # measurement tests that are run by hand.
    local cf cb
    for cf in crates/*/tests/*.rs; do
      [ -e "$cf" ] || continue
      cb=$(basename "$cf" .rs)
      case "$cb" in
        perf_*) continue ;;
        smoke_*) echo -e "smoke:${cb}\tsmoke" ;;
        *) echo -e "integration:${cb}\tintegration" ;;
      esac
    done | sort -u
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

# A stage exists when the inventory lists exactly that name.
stage_exists() {
  all_stages | cut -f1 | grep -qxF -- "$1"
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
      integration:shim_survival | integration:qa_session_env | integration:qa_agent_recovery)
        # These tests start `aibterm-shim`, which a test run of the daemon crate does not build.
        cargo build -q -p aibterm-shim || return $?
        cmd=(cargo test -q -p aibterm-daemon --test "$name" --no-fail-fast)
        [ -n "$m" ] && cmd+=(-- "$m")
        ;;
      *:*)
        if [ -f "tests/$tier/$name.py" ]; then
          cmd=("$PYTHON_BIN" -m pytest -q "tests/$tier/$name.py")
          [ -n "$m" ] && cmd+=(-k "$m")
        else
          # A crate-level test file: run it in every crate that has one of this name.
          local cf
          cmd=(cargo test -q)
          for cf in crates/*/tests/"$name".rs; do
            [ -e "$cf" ] || continue
            cmd+=(-p "$(basename "$(dirname "$(dirname "$cf")")")")
          done
          cmd+=(--test "$name" --no-fail-fast)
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

# A refused invocation must not leave an earlier run's STATUS to be read as its result.
usage_error() {
  rm -f "$OUT/STATUS"
  echo "$1"
  exit 2
}

mode=full; stages=(); tiers_csv=""; match_pat=""
while [ $# -gt 0 ]; do
  case "$1" in
    --quick)  mode=tier; tiers_csv="lint,smoke,unit"; shift ;;
    --tier)   mode=tier; tiers_csv="${2:-}"; shift; [ $# -gt 0 ] && shift ;;
    --failed) mode=failed; shift ;;
    --list)   all_stages; exit 0 ;;
    --status) line; exit 0 ;;
    --report) [ -f "$OUT/report.md" ] && cat "$OUT/report.md" || line; exit 0 ;;
    --match)  [ -n "${2:-}" ] || usage_error "--match needs a test name pattern"
              match_pat="$2"; shift 2 ;;
    --only)   mode=only; shift
              while [ $# -gt 0 ] && [[ "$1" != --* ]]; do stages+=("$1"); shift; done ;;
    *)        rm -f "$OUT/STATUS"; sed -n '2,18p' "$0"; exit 2 ;;
  esac
done

case $mode in
  full)
    while IFS= read -r line_stg; do [ -n "$line_stg" ] && stages+=("$line_stg"); done < <(all_stages | cut -f1) ;;
  tier)
    [ -n "$tiers_csv" ] || usage_error "--tier needs a comma-separated list (known: ${TIERS[*]})"
    # An empty field (leading, trailing or doubled comma) is a typo, not "all tiers".
    case ",$tiers_csv," in *,,*) usage_error "empty tier name in '$tiers_csv' (known: ${TIERS[*]})" ;; esac
    IFS=, read -r -a want_tiers <<<"$tiers_csv"
    for want in "${want_tiers[@]}"; do
      known_tier=0
      for t in "${TIERS[@]}"; do [ "$t" = "$want" ] && known_tier=1; done
      [ "$known_tier" = 1 ] || usage_error "unknown tier: '$want' (known: ${TIERS[*]})"
    done
    while IFS= read -r line_stg; do [ -n "$line_stg" ] && stages+=("$line_stg"); done < <(all_stages | awk -F'\t' -v tl=",$tiers_csv," 'index(tl, ","$2",")>0{print $1}') ;;
  failed)
    [ -f "$OUT/summary.tsv" ] || usage_error "NORUN no previous run to take failures from (run a tier or the full gate first)"
    # A failed stage whose test file is gone cannot be re-run: drop its row and say so.
    known_stages=$(all_stages | cut -f1)
    gone=$(mktemp)
    while IFS= read -r line_stg; do
      [ -n "$line_stg" ] || continue
      if grep -qxF -- "$line_stg" <<<"$known_stages"; then
        stages+=("$line_stg")
      else
        echo "dropped from the history: $line_stg (the stage no longer exists)" >&2
        echo "$line_stg" >>"$gone"
      fi
    done < <(awk -F'\t' '$3=="FAIL"{print $1}' "$OUT/summary.tsv")
    if [ -s "$gone" ]; then
      awk -F'\t' -v gone="$gone" 'BEGIN{while((getline l < gone)>0) g[l]=1} !($1 in g)' "$OUT/summary.tsv" >"$OUT/summary.tsv.tmp"
      mv "$OUT/summary.tsv.tmp" "$OUT/summary.tsv"
    fi
    rm -f "$gone"
    [ ${#stages[@]} -eq 0 ] && { echo "PASS nothing-failed"; exit 0; } ;;
esac

[ ${#stages[@]} -eq 0 ] && usage_error "no stages matched (try --list)"

# Check every name before running anything, so a typo cannot follow a half-finished run.
known_stages=$(all_stages | cut -f1)
for s in "${stages[@]}"; do
  grep -qxF -- "$s" <<<"$known_stages" || usage_error "unknown stage: $s (try --list)"
done

new=$(mktemp)
for s in "${stages[@]}"; do
  tr=$(stage_tier "$s"); [ -z "$tr" ] && tr="${s%%:*}"
  d="$OUT/${s//:/_}"; rm -rf "$d"; mkdir -p "$d"
  t0=$SECONDS
  if run_stage "$s" "$match_pat" >"$d/log" 2>&1; then st=PASS; else st=FAIL; fi
  # A filter that selects nothing leaves a cargo test stage green with zero tests run.
  if [ "$st" = PASS ] && [ -n "$match_pat" ] && grep -q '^test result:' "$d/log"; then
    ran=$(awk '/^test result:/{for(i=1;i<NF;i++) if($(i+1)=="passed;") n+=$i} END{print n+0}' "$d/log")
    if [ "$ran" -eq 0 ]; then
      st=FAIL
      echo "error: --match '$match_pat' selected no test in stage $s" >>"$d/log"
    fi
  fi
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

sort -t $'\t' -u -k1,1 "$new" >"$OUT/last.tsv"
if [ "$mode" = full ] || [ ! -f "$OUT/summary.tsv" ]; then
  cp "$OUT/last.tsv" "$OUT/summary.tsv"
else
  # Keep every earlier row except those of the stages just run, compared on the whole stage name.
  { awk -F'\t' -v ran="$new" 'BEGIN{while((getline l < ran)>0){split(l,a,"\t"); seen[a[1]]=1}} !($1 in seen)' "$OUT/summary.tsv"; cat "$new"; } \
    | sort -t $'\t' -u -k1,1 >"$OUT/summary.tsv.tmp"
  mv "$OUT/summary.tsv.tmp" "$OUT/summary.tsv"
fi
rm -f "$new"
write_reports
r=$(line_for_file "$OUT/last.tsv"); echo "${r%% *}" >"$OUT/STATUS"; echo "$r"
[ "${r%% *}" = PASS ]
