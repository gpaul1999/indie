# Validation Log: Multichain DEX Spread Scanner

Scenarios V1–V9 are defined in [quickstart.md](../quickstart.md). They need outbound HTTPS to the public RPC
hosts (or `RPC_URL_<CHAIN>` overrides), which the cloud container's proxy refuses, so they are **pending a run
on the user's machine**. Tick each item and add a row to the log when done.

## Pending user validation (live RPC)

- [ ] T021 — V1 full scan prints a ranked table + coverage, exit 0, < 10 min (SC-001)
- [ ] T021 — V2 two rows checked against a block explorer / DEX UI at the recorded block, within 0.1 % (SC-002)
- [ ] T021 — V3 `RPC_URL_POLYGON=http://127.0.0.1:9 … scan` → Polygon skipped with reason, others reported, exit 0
- [ ] T021 — V4 coverage accounts for ≥ 95 % of venue × asset combinations (SC-004)
- [ ] T021 — V9 `dex-spread` (no subcommand; `--once` removed 2026-12-19) unchanged (FR-016)
- [ ] T025 — V5 CSV opens in a spreadsheet; 3 spreads recomputed from the price columns match to 0.01 pp (SC-003, SC-005)
- [ ] T025 — V6 two scans back to back → two distinct file pairs, nothing overwritten
- [ ] T029 — V7 `--chains arbitrum,base --min-tvl-usd 1000000` → only those chains, no row below 1M TVL
- [ ] T029 — V8 custom `--config` with an extra chain + `uniswap_v3` venue appears without rebuild (SC-006)
- [ ] T033 — full V1–V9 re-run on the final build

## Log

| Date | Scenario | Where | Result |
|---|---|---|---|
| 2026-12-16 | Offline failure path (all 7 RPC hosts refused by proxy) | cloud container | every chain `skipped` with reason, report + CSV/JSON still written, exit 1 ("no chain could be scanned") |
| 2026-12-16 | End-to-end on local devnets: two anvil 1.5.1 chains (chain-id 1 on :8545, 8453 on :8546) with Multicall3 (mds1 source) at its canonical address and mock factory / Uniswap-style pool (uint8 feeProtocol) / PancakeSwap-style pool (uint32) / ERC20 contracts at the real config addresses; `RPC_URL_ETHEREUM`/`RPC_URL_BASE` overrides, `--chains ethereum,base` | cloud container | 12,736 + 5,032 candidates resolved in chunks of 300; 6 pools found; UNI rows exactly as seeded: 3.0303 % cross-chain (Base Uniswap 5.94 vs Ethereum PancakeSwap 6.12), 2.0000 % same-chain, 1.0101 % cross-chain; WETH at equal prices not reported; pool without code dropped as `call failed`; per-side blocks recorded in CSV; exit 0 |
| 2026-12-16 | Same devnets, Base RPC pointed at a closed port, `--min-spread-bps 100 --out scans2` | cloud container | Base `skipped` with reason, Ethereum reported (1 row ≥ 1 %), files written to `scans2/`, exit 0 (≈ V3, V7 offline) |
| 2026-12-16 | Invalid input: `--chains solana`, `--min-spread-bps 0`, missing `--config`, unknown TOML key, bad `--token-list` | cloud container | message naming the entry on stderr, exit 2 |
