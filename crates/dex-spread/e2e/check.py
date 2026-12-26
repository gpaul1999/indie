"""snapshot <dir>: wallet balances. check <dir>: SC-501/502 checks on the last trade."""
import json, os, re, subprocess, sys
CAST = os.environ.get("CAST", "cast")
W = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
KEY = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
RPC = {"ethereum": "http://127.0.0.1:8545", "base": "http://127.0.0.1:8546"}
TOK = {("ethereum", "WETH"): "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2", ("ethereum", "USDC"): "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
       ("ethereum", "UNI"): "0x1f9840a85d5aF5bf1D1762F925BDADdC4201F984", ("base", "WETH"): "0x4200000000000000000000000000000000000006",
       ("base", "USDC"): "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", ("base", "UNI"): "0xc3De830EA07524a0761646a6a4e4be0e114a3C83"}
SPENDERS = {"ethereum": ["0x68b3465833fb72A70ecDF485E0e4C7bD8665Fc45", "0x13f4EA83D0bd40E75C8222255bc855a974568Dd4", "0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE"],
            "base": ["0x2626664c2603336E57B271c5C0b26F421741e481", "0x678Aa4bF4E210cf2166753e054d5b7c31cc7fa86", "0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE"]}
def cast(*a):
    return subprocess.run([CAST, *a], capture_output=True, text=True, check=True).stdout.strip().split()[0]
def balance(chain, sym):
    if sym in ("ETH",):
        return int(cast("balance", W, "--rpc-url", RPC[chain]))
    return int(cast("call", TOK[(chain, sym)], "balanceOf(address)(uint256)", W, "--rpc-url", RPC[chain]))
def snapshot():
    return {f"{c}:{s}": balance(c, s) for c in RPC for s in ("ETH", "WETH", "USDC", "UNI")}

mode, d = sys.argv[1], sys.argv[2]
if mode == "snapshot":
    print(json.dumps(snapshot())); sys.exit()
ok = True
def check(cond, what):
    global ok
    ok &= bool(cond)
    print(("PASS " if cond else "FAIL ") + what)
msgs = [json.loads(l) for l in open(f"{d}/telegram.jsonl")] if os.path.exists(f"{d}/telegram.jsonl") else []
texts = [m["body"].get("text", "") for m in msgs if m["path"].endswith("sendMessage")]
print("--- telegram (execution) ---")
for t in texts:
    if not (t.startswith("📈") or t.startswith("🚨") or "Ước tính" in t[:40] or t.startswith("💰") or t.startswith("🟢") or t.startswith("dex-spread")):
        print(">", t.replace("\n", "\n  "))
journal = f"{d}/out/trades.jsonl"
if os.path.exists(journal):
    t = json.loads(open(journal).read().splitlines()[-1])
    print("--- journal ---"); print("outcome", t["outcome"], "| reason", t["reason"], "| realized", t["realized_net_usd"], "| est e18", t["estimate_net_e18"])
    for s in t["steps"]: print("  step", s["step"], s["chain"], s["status"])
    # Independent recomputation: Σ (after-before)·usd/10^dec, gains rounded down and losses up.
    total = 0
    for c in t["changes"]:
        diff = int(c["after"]) - int(c["before"])
        p, q = abs(diff) * int(c["usd_e18"]), 10**c["decimals"]
        total += p // q if diff >= 0 else -((p + q - 1) // q)
    check(total == int(t["realized_net_e18"]), f"realized net {t['realized_net_e18']} == recomputed {total}")
    before = json.load(open(f"{d}/before.json")); now = snapshot()
    names = {"ethereum": "ethereum", "base": "base"}
    for c in t["changes"]:
        sym = "ETH" if c["token"] == "ETH" else c["token"]
        k = f"{c['chain']}:{sym}"
        check(int(c["before"]) == before[k] and int(c["after"]) == now[k], f"journal balance {k} matches chain (before {c['before']}, after {c['after']})")
    allow = [(c, s, sp) for c in RPC for s in ("WETH", "USDC", "UNI") for sp in SPENDERS[c]]
    left = [(c, s, sp) for c, s, sp in allow if int(cast("call", TOK[(c, s)], "allowance(address,address)(uint256)", W, sp, "--rpc-url", RPC[c])) != 0]
    check(not left, f"all allowances 0 afterwards {left}")
    tx_msgs = [x for x in texts if re.match(r"^(✅|❌|⏳) [^:\n]+ · ", x)]
    check(len(tx_msgs) == len(t["steps"]), f"one message per transaction ({len(tx_msgs)} messages, {len(t['steps'])} txs)")
    replies = [m for m in msgs if m["path"].endswith("sendMessage") and re.match(r"^(✅|❌|⏳) [^:\n]+ · ", m["body"].get("text", ""))]
    check(all("reply_to_message_id" in m["body"] for m in replies), "every tx message replies to the alert")
else:
    print("--- no journal ---")
leak = []
for root, _, files in os.walk(d):
    for f in files:
        text = open(os.path.join(root, f), errors="replace").read()
        for secret in (KEY, KEY[:16], "BOTSECRET", "apikey=SECRET", "SENDSECRET", "BINSECRET"):
            if secret in text and not f.endswith(".toml") and f not in ("press",):
                leak.append((f, secret))
check(not leak, f"no key / token / rpc secret in any output {leak}")
# specs/006: exchange data on every run; KuCoin's prices per CEX_MODE.
cex_mode = open(f"{d}/cex_mode").read().strip() if os.path.exists(f"{d}/cex_mode") else ""
status = [t for t in texts if t.startswith("🏦 Dữ liệu sàn")]
check(status and "✓ Binance: 0 mạng" in status[0] and "✗ OKX: tắt, cần API key chỉ đọc" in status[0],
      "exchange status notice (Binance with key, OKX without)")
reqs = [json.loads(l) for l in open(f"{d}/cex.jsonl")] if os.path.exists(f"{d}/cex.jsonl") else []
signed = [r for r in reqs if r["path"].startswith("/sapi/v1/capital/config/getall?")]
check(signed and "signature=" in signed[0]["path"] and {k.lower(): v for k, v in signed[0]["headers"].items()}.get("x-mbx-apikey") == "BINKEY",
      "Binance coin data is a signed GET with the key header")
check(not any("/api/v5/asset/currencies" in r["path"] for r in reqs), "no OKX signed call without a key")
check(any("cặp DEX↔sàn" in t for t in texts), "cycle line counts DEX↔CEX pairs")
if cex_mode:
    err = open(f"{d}/watch.err").read()
    check("network names not in [cex.networks.kucoin]" in err and "linea" in err, "unknown network names logged")
    check(any("🏦 Giá sàn: KuCoin" in t for t in texts) or cex_mode != "route", "KuCoin price line in the DEX pair message")
    want = {"route": "🏦 Qua sàn KuCoin thay cho cầu (chỉ quan sát): nạp trên Base (10 xác nhận) → rút trên Ethereum, phí rút 0.5000 UNI",
            "dexcex_a": "📥 Nạp lên KuCoin trên Ethereum (12 xác nhận)",
            "dexcex_b": "📤 Rút về Ethereum: phí rút 0.5000 UNI"}[cex_mode]
    hits = [t for t in texts if want in t]
    check(hits, f"{cex_mode}: message with '{want}'")
    if cex_mode == "route":
        check(hits and "✅ Lãi ròng qua sàn" in hits[0] and not any(t.startswith("🚫") or "\n🚫" in t for t in texts),
              "route profitable, LI.FI refusal alone does not block")
        check(not os.path.exists(journal), "executor does not trade the CEX route")
    else:
        check(hits and "🏦 DEX↔sàn" in hits[0] and "💰 UNI · ước tính DEX↔sàn (chỉ quan sát)" in hits[0], "DEX↔CEX estimate sent")
print("ALL PASS" if ok else "SOME FAILED")
