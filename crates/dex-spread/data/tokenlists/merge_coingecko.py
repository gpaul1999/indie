"""Rebuild coingecko-merged.json (see SOURCES.md).

Usage: python merge_coingecko.py <lists_dir> <platforms.json> <out.json>

<lists_dir> must hold one file per PLATFORM_CHAIN_ID key, named "<platform>.json",
downloaded from https://tokens.coingecko.com/<platform>/all.json (Token Lists format,
per-chain, with decimals).

<platforms.json> is the full response of
https://api.coingecko.com/api/v3/coins/list?include_platform=true
(no API key needed; one call, ~3.8 MB as of 2026-12).

For each CoinGecko coin with verified contract addresses (present in the matching
per-chain list, so decimals are the chain's own ground truth) on >= 2 of the target
chains, emits one token entry per chain with `extensions.bridgeInfo` cross-referencing
its siblings - the same Token Lists schema the project's `scan::tokens::parse_list`
already expects, so no code change is needed to consume the result.
"""

import json
import sys

lists_dir = sys.argv[1]
platforms_path = sys.argv[2]
out_path = sys.argv[3]

# CoinGecko platform id -> EVM chainId (must match this project's scan.toml chain ids)
PLATFORM_CHAIN_ID = {
    "ethereum": 1,
    "optimistic-ethereum": 10,
    "binance-smart-chain": 56,
    "polygon-pos": 137,
    "base": 8453,
    "arbitrum-one": 42161,
    "avalanche": 43114,
}

per_chain = {}  # platform -> {address_lower: {"address":orig,"symbol":..,"name":..,"decimals":..}}
for platform in PLATFORM_CHAIN_ID:
    with open(f"{lists_dir}/{platform}.json", encoding="utf-8-sig") as f:
        d = json.load(f)
    m = {}
    for t in d["tokens"]:
        m[t["address"].lower()] = {
            "address": t["address"],
            "symbol": t["symbol"],
            "name": t["name"],
            "decimals": t["decimals"],
        }
    per_chain[platform] = m
    print(f"{platform}: {len(m)} tokens", file=sys.stderr)

with open(platforms_path, encoding="utf-8-sig") as f:
    coins = json.load(f)

tokens_out = []
linked_coins = 0
for coin in coins:
    plats = coin.get("platforms") or {}
    verified = {}
    for platform, addr in plats.items():
        if platform not in PLATFORM_CHAIN_ID or not addr:
            continue
        entry = per_chain[platform].get(addr.lower())
        if entry is not None:
            verified[platform] = entry
    if len(verified) < 2:
        continue
    linked_coins += 1
    chain_ids = {p: PLATFORM_CHAIN_ID[p] for p in verified}
    for platform, entry in verified.items():
        bridge_info = {
            str(chain_ids[other]): {"tokenAddress": other_entry["address"]}
            for other, other_entry in verified.items()
            if other != platform
        }
        tokens_out.append(
            {
                "chainId": chain_ids[platform],
                "address": entry["address"],
                "name": entry["name"],
                "symbol": entry["symbol"],
                "decimals": entry["decimals"],
                "extensions": {"bridgeInfo": bridge_info},
            }
        )

print(f"linked coins: {linked_coins}, emitted token entries: {len(tokens_out)}", file=sys.stderr)

out = {
    "name": "CoinGecko multichain (merged)",
    "version": {"major": 1, "minor": 0, "patch": 0},
    "tokens": tokens_out,
}
with open(out_path, "w", encoding="utf-8") as f:
    json.dump(out, f)
print(f"wrote {out_path}", file=sys.stderr)
