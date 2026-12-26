#!/bin/bash
# The normal run: start watch, wait for the trade (or the skip / dry-run notice), then check.
# usage: run.sh <name> <same|cross> <scenario: none|trap|tax|honeypot|preheld> <press: none|sell|hold> <mode: dry_run|live>
. "$(dirname "$0")/lib.sh"
watch ""
for i in $(seq 1 "${WAIT:-240}"); do
  sleep 1
  [ -s "$D/out/trades.jsonl" ] && break
  grep -q '⏭\|🧪\|🚫' "$D/telegram.jsonl" 2>/dev/null && { sleep 2; break; }
done
[ -n "${CMD:-}" ] && { echo "$CMD" > "$D/cmd"; sleep 6; }
sleep 8
python3 -I "$E/check.py" check "$D"
kill $W $L $T $X $A1 $A2 2>/dev/null; wait 2>/dev/null
