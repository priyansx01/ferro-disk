#!/usr/bin/env bash
# Runs a command, keeps its output in a log, and on failure turns the last
# lines into a GitHub error annotation so the failure is readable from the
# pull request's checks without opening the log.
# Usage: run.sh "Step name" command args...
set -uo pipefail
name="$1"; shift
log="$(mktemp)"
"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if [ "$status" -ne 0 ]; then
  # Every panic with the lines after it (backtrace frames dropped), then
  # the end of the log.
  panics="$(grep -E -A10 'panicked at' "$log" | grep -E -v '^\s+([0-9]+: |at )' | head -n 150)"
  tail="$(grep -E -v '^\s+(Compiling|Checking|Downloaded|Downloading|Fresh) |^\s+([0-9]+: |at )' "$log" | tail -n 30)"
  body="${panics}
----
${tail}"
  body="${body//'%'/'%25'}"
  body="${body//$'\r'/'%0D'}"
  body="${body//$'\n'/'%0A'}"
  echo "::error title=${name} failed::${body}"
fi
# On success, leave a short summary (test counts, harness results) as a
# notice, so the checks page shows what actually ran.
if [ "$status" -eq 0 ]; then
  summary="$(grep -E '^(test result:|running [0-9]+ tests?|attached at|filled|verified|roundtrip ok)' "$log" | sort | uniq -c | tail -n 20)"
  if [ -n "$summary" ]; then
    summary="${summary//'%'/'%25'}"
    summary="${summary//$'\r'/'%0D'}"
    summary="${summary//$'\n'/'%0A'}"
    echo "::notice title=${name}::${summary}"
  fi
fi
rm -f "$log"
exit "$status"
