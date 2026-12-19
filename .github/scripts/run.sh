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
  body="$(grep -E -v '^\s+(Compiling|Checking|Downloaded|Downloading|Fresh) ' "$log" | tail -n 60)"
  body="${body//'%'/'%25'}"
  body="${body//$'\r'/'%0D'}"
  body="${body//$'\n'/'%0A'}"
  echo "::error title=${name} failed::${body}"
fi
rm -f "$log"
exit "$status"
