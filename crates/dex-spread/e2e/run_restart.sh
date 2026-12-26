#!/bin/bash
# Kill watch while the bridge is pending, restart it: it must start paused with the checklist.
# usage: run_restart.sh <name>   (cross-chain, live)
. "$(dirname "$0")/lib.sh" "$1" cross none none live
watch 1
for i in $(seq 1 120); do sleep 1; grep -q 'Bridge · Base' "$D/telegram.jsonl" 2>/dev/null && break; done
sleep 1; kill $W; wait $W 2>/dev/null
echo "--- killed mid-bridge; marker:"; cat "$D/out/open_trade.json"; echo
watch 2
sleep 15; echo /status > "$D/cmd"; sleep 8
python3 -I - "$D/telegram.jsonl" <<'PY'
import json, sys
msgs = [json.loads(l)["body"].get("text", "") for l in open(sys.argv[1]) if "sendMessage" in l]
for m in msgs:
    if m.startswith(("⛔", "📊 Giao dịch", "✅", "⏭", "🏁")): print(">", m.replace("\n", "\n  "))
PY
echo "allowance UNI → LI.FI on base: $("$CAST" call 0xc3De830EA07524a0761646a6a4e4be0e114a3C83 'allowance(address,address)(uint256)' 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266 0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE --rpc-url http://127.0.0.1:8546)"
echo "journal lines: $(grep -c "" "$D/out/trades.jsonl" 2>/dev/null || echo 0)"
kill $W $L $T $X $A1 $A2 2>/dev/null; wait 2>/dev/null
