#!/usr/bin/env bash
# The tests of a cargo-nextest run that took at least <seconds>, from its JUnit reports (the `ci`
# profile in .config/nextest.toml), slowest first: a GitHub warning for each and, in the job
# summary, a table of them. A warning, not a failure: a slow test is a cost to look at, as the
# merge queue waits for the slowest. Prints no table when none is that slow, and nothing when no
# report was written (a build that failed). Several reports, such as one per runner of a split run,
# are read together. With TEST_SECONDS set (the Tests step's wall time), the summary first says how
# much of the first report's run went on building and listing tests and how much on running them.
#
#   .github/scripts/slow-tests.sh 5 target/nextest/ci/junit.xml
set -euo pipefail
# A decimal point in the report's seconds and in what is printed, whatever the runner's locale.
export LC_ALL=C

seconds="${1:?usage: slow-tests.sh <seconds> <junit.xml>...}"
shift
reports=()
for r in "$@"; do
  if [ -f "$r" ]; then reports+=("$r"); fi
done
[ "${#reports[@]}" -gt 0 ] || exit 0

summary="${GITHUB_STEP_SUMMARY:-/dev/stdout}"
# Nextest reports wall time on the root element. Summing test cases would count parallel
# tests several times. The GDAL/DuckDB pass moves the first report to junit-first.xml.
if [[ ${TEST_SECONDS:-} =~ ^[0-9]+$ ]]; then
  awk -v total="$TEST_SECONDS" '
    /<testsuites / && match($0, / time="[0-9.]+"/) {
      run = substr($0, RSTART + 7, RLENGTH - 8) + 0
      printf "### Tests (first pass)\n\nBuild and discovery: %.2f min · Running tests: %.2f min\n\n",
        (total > run ? total - run : 0) / 60, run / 60
      exit
    }
  ' "${reports[0]}" >> "$summary"
fi

# "<seconds> <binary> <test>" a line, the seconds as the report gives them: sorted whole and only
# rounded when shown. As in flaky-tests.sh, a `<testcase` on a line is always a test's own: the
# output of failed attempts in the report is escaped. A test in two reports (one run without GDAL
# and DuckDB, one with) is listed once, at its longest.
slow=$(awk -v min="$seconds" '
  function attr(line, name) {
    if (match(line, " " name "=\"[^\"]*\"") == 0) return ""
    return substr(line, RSTART + length(name) + 3, RLENGTH - length(name) - 4)
  }
  /<testcase / { t = attr($0, "time") + 0; if (t >= min) print attr($0, "time"), attr($0, "classname"), attr($0, "name") }
' "${reports[@]}" | sort -k1,1nr | awk '!seen[$2 " " $3]++')
[ -n "$slow" ] || exit 0

count=$(wc -l <<< "$slow")
# GitHub shows at most 10 warnings from a step: the slowest 9 each, and one for the rest.
head -n 9 <<< "$slow" | while read -r time binary test; do
  printf '::warning title=Slow test::%.1f s: %s %s\n' "$time" "$binary" "$test"
done
if [ "$count" -eq 10 ]; then
  echo "::warning title=Slow tests::1 more test took ${seconds} s or longer: see the job summary."
elif [ "$count" -gt 10 ]; then
  echo "::warning title=Slow tests::$((count - 9)) more tests took ${seconds} s or longer: see the job summary."
fi

{
  echo "### Tests that took ${seconds} s or longer (${count})"
  echo
  echo "Each is worth making cheaper: a smaller fixture, fewer equivalent cases, a completion signal instead of a timer."
  echo
  echo "| Seconds | Binary | Test |"
  echo "|---:|---|---|"
  while read -r time binary test; do
    printf '| %.1f | `%s` | `%s` |\n' "$time" "$binary" "$test"
  done <<< "$slow"
} >> "$summary"
