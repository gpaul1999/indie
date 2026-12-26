#!/bin/bash
# Shared setup of run.sh and run_restart.sh (sourced): two local anvil chains, mocks, watch().
# usage: run.sh <name> <same|cross> <scenario: none|trap|tax|honeypot|preheld> <press: none|sell|hold> <mode: dry_run|live>
# env: ANVIL, CAST (default from PATH); LIFI_MODE (stall | fail_norefund | deny); CEX_MODE (route | dexcex_a |
# dexcex_b, KuCoin prices in mock_cex.py; empty = KuCoin lists nothing); CMD (a chat command sent after
# the trade, e.g. /status); WALLET_ENV (default: the anvil test key); WAIT (seconds, default 240).
set -u
E=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$E/../../.." && pwd)
export CAST=${CAST:-cast}; ANVIL=${ANVIL:-anvil}
NAME=$1 CFG=$2 SCEN=$3 PRESS=$4 MODE=$5
D=$E/runs/$NAME; rm -rf "$D"; mkdir -p "$D/out"
sed -e "s/mode = \"MODE\"/mode = \"$MODE\"/" -e "s|OUT_DIR|$D/out|" "$E/scan_$CFG.toml" > "$D/scan.toml"
echo "$PRESS" > "$D/press"
echo "${LIFI_MODE:-}" > "$D/lifi_mode"
echo "${CEX_MODE:-}" > "$D/cex_mode"
"$ANVIL" --port 8545 --chain-id 1 --auto-impersonate --silent & A1=$!
"$ANVIL" --port 8546 --chain-id 8453 --auto-impersonate --silent & A2=$!
sleep 1.5
python3 -I "$E/seed.py" "$E/out" "$SCEN" || { kill $A1 $A2; exit 1; }
python3 -I "$E/mock_lifi.py" 9101 "$D/lifi.jsonl" "$CAST" "$D" & L=$!
python3 -I "$E/mock_telegram.py" 9102 "$D/telegram.jsonl" "$D" & T=$!
python3 -I "$E/mock_cex.py" 9103 "$D/cex.jsonl" "$D" & X=$!
sleep 0.5
python3 -I "$E/check.py" snapshot "$D" > "$D/before.json"
# The public anvil test account #0: never a real key.
WALLET_ENV=${WALLET_ENV:-WALLET_PRIVATE_KEY=0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80}
watch() {
  env TELEGRAM_BOT_TOKEN=777:BOTSECRET TELEGRAM_CHAT_ID=42 TELEGRAM_API_URL=http://127.0.0.1:9102 \
    LIFI_API_URL=http://127.0.0.1:9101 CEX_API_URL=http://127.0.0.1:9103 BINANCE_API_KEY=BINKEY BINANCE_API_SECRET=BINSECRET \
    "$WALLET_ENV" \
    "$ROOT/target/debug/dex-spread" watch --config "$D/scan.toml" --token-list "$E/uni-only.json" > "$D/watch$1.out" 2> "$D/watch$1.err" &
  W=$!
}
