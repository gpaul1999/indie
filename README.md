# indie — read-only DEX price research tools (Rust)

One binary, `dex-spread`, in `crates/dex-spread/`. It only reads on-chain state through public
JSON-RPC `eth_call`s. It never holds keys, signs anything or sends transactions.

- `dex-spread` (no subcommand): price of a few configured assets on several DEXes and chains, with min/max/spread
  (feature 001, `specs/001-dex-price-spread/`).
- `dex-spread scan`: multichain spread scanner (feature 002, `specs/002-multichain-spread-scanner/`).

## Scanner

`scan` takes every token from the vendored token lists (Uniswap default list, PancakeSwap lists, and a
CoinGecko-derived cross-chain list, see `crates/dex-spread/data/tokenlists/SOURCES.md`). It groups the
same token across chains using the lists' `bridgeInfo`, then looks up its Uniswap v3 and PancakeSwap v3
pools against each chain's stablecoins and
wrapped native token on 7 EVM chains (Ethereum, Arbitrum, Base, BNB Chain, Optimism, Polygon, Avalanche).
For each pool it reads the price and both token balances at one pinned block per chain. It then reports
every pair of venues, cross-chain and same-chain, where the same token's USD price differs, with the
spread % and the TVL (USD) on both sides.

```bash
cargo run --release -p dex-spread -- scan
```

```bash
cargo run --release -p dex-spread -- scan --chains arbitrum,base --min-tvl-usd 1000000 --min-spread-bps 100 --top 50
```

```bash
cargo run --release -p dex-spread -- scan --config my-scan.toml --token-list my.tokenlist.json --out research/scans
```

| Option | Default | Meaning |
|---|---|---|
| `--config <PATH>` | built-in `crates/dex-spread/config/scan.toml` | chains, RPC URLs, quotes (stables + wrapped native), venues, settings |
| `--token-list <PATH>` (repeatable) | built-in snapshots | replace the token universe (Token Lists JSON) |
| `--chains <k1,k2>` | all | scan only these chain keys |
| `--min-tvl-usd <USD>` | 50000 | minimum pool TVL on **both** sides |
| `--min-spread-bps <BPS>` | 300 (3 %) | minimum spread |
| `--top <N>` | 30 | rows printed; the files always contain every row |
| `--out <DIR>` | `scans` | output folder |

Spreads above 50 % (`suspect_spread_bps`) are dropped, not reported. They are near-certainly a wrong
token mapping or a dust pool, not an opportunity.

**RPC endpoints**: the defaults are public publicnode.com endpoints. Override any chain with
`RPC_URL_<CHAIN KEY>`, for example `RPC_URL_ETHEREUM=https://…`. Keep URLs that contain API keys in
environment variables, never in the config file.

**Output**: progress lines go to stderr. Stdout gets the ranked table, then a per-chain coverage summary
(block, candidates, pools found/read, dropped pools by reason, skipped chains with the reason). Every
scan also writes `scans/scan-<UTC>.csv` (one row per deviation) and `scans/scan-<UTC>.json` (settings,
token lists, coverage, all venue prices, deviations). Existing files are never overwritten. Formats:
`specs/002-multichain-spread-scanner/contracts/output.md`.

**Exit codes**: 0 = scan finished (even if some chains were skipped); 1 = no chain could be scanned or
the files could not be written; 2 = invalid option or config. The error message names the entry.

**How prices are computed**: exact integer math (U256/U512) from `sqrtPriceX96`. A pool quoted in the
wrapped native token is converted to USD through that chain's deepest wrapped-native/stablecoin pool,
and stablecoins are taken as exactly 1 USD. Each venue's price for an asset comes from its highest-TVL
pool. TVL is the pool's token balances × USD prices. See `specs/002-multichain-spread-scanner/research.md`.

Contracts: [CLI](specs/002-multichain-spread-scanner/contracts/cli-scan.md) ·
[config](specs/002-multichain-spread-scanner/contracts/scan-config.md) ·
[output files](specs/002-multichain-spread-scanner/contracts/output.md).

## Watch job → Telegram

`dex-spread watch` runs the scanner in a loop, every `settings.watch_interval_secs` (default 600 = 10 min),
and sends **one Telegram message per deviation**. Each message gives the asset, spread %, cross-/same-chain,
and for both sides chain · DEX · fee, pair, price, TVL, pool address and block. A pair is sent as soon as both
of its chains have been read, without waiting for the whole scan. Every cycle sends every pair above the
thresholds again; there is no deduplication. The thresholds are the scan's `min_spread_bps`,
`min_tvl_usd` and `suspect_spread_bps` (see above — spreads above it are dropped).

Each alert that nets a positive estimated profit gets a reply with that **estimated profit of executing
it** (buy on the cheaper pool, bridge if the chains differ, sell on the dearer pool), built from live
quotes rather than the spot price; a loss, or an estimate that failed (no quote, no gas price), is not
sent, to keep the chat to alerts worth acting on:

- **Swaps, slippage included**: each pool's own QuoterV2 (`quoteExactInputSingle`, the simulation DEX
  interfaces use for "you receive"), for every size in `settings.trade_sizes_usd` (default 100 → 100,000
  USD); the reply shows the most profitable size, the amounts in and out and the fill price vs the spot
  price. A size the pool cannot fill (quote hits the price limit) is skipped.
- **Gas**: the quoter's gas estimate + 65,000 for router/token transfers, at the chain's `eth_gasPrice`;
  on Base/Optimism (`l1_fee = "op_stack"`) and Arbitrum (`l1_fee = "arbitrum"`) plus the L1 data fee
  read from the chain's own oracle.
- **Bridge** (cross-chain only, and only when the trade is still profitable before it): a LI.FI quote for
  the exact amount bought (`li.quest`, cheapest route); the sell leg is quoted again with what arrives,
  and LI.FI's gas and not-already-deducted fees are subtracted. Optional `LIFI_API_KEY` raises its rate limit.

A cost that cannot be priced is never counted as zero: the reply names it ("⚠ Chưa tính …") and marks the
result "chưa đủ chi phí". The estimate never delays or changes the alert itself. Quotes are taken at the
latest block, a few seconds after the alert's block. Details: `specs/004-execution-profit/`.

1. In Telegram, open **@BotFather** → `/newbot` → copy the token.
2. Send any message to your new bot, then open `https://api.telegram.org/bot<TOKEN>/getUpdates` in a browser
   and copy `message.chat.id`.
3. Run:

```bash
cp crates/dex-spread/config/scan.toml my-scan.toml   # edit thresholds / interval / chains here
```
```bash
cp .env.example .env   # fill in TELEGRAM_BOT_TOKEN and TELEGRAM_CHAT_ID; .env is gitignored
```
```bash
cargo run --release -p dex-spread -- watch --config my-scan.toml
```

`.env`, if present in the working directory, is loaded before the config; a variable already set in the
environment wins over `.env`.

- **Config changes without restart**: the `--config` file is re-read before every cycle. An invalid edit is
  logged and the last valid config is kept. Without `--config`, the built-in config is used, and changing it
  needs a rebuild. `watch` accepts only `--config` and `--token-list`. Thresholds, chains and interval are
  set in the file only, so a command-line value can never override a later edit.
- **Messages**: a start message confirms the setup. If no chain at all can be scanned in a cycle, a warning
  is sent. Messages go out ≥ 1.1 s apart; a Telegram 429 is waited out and retried. Telegram errors are
  logged and never stop the job. If a cycle produces more messages than fit before the next cycle
  (about 500 at 10 minutes), the unsent ones are dropped when the next cycle starts, since that cycle
  resends every pair still deviating. One notice says how many were dropped.
- **Secrets**: the bot token, chat id and any RPC URL with an API key come only from environment variables.
  They never appear in logs: RPC URLs in error messages are replaced by `<rpc_url>`.
- `TELEGRAM_API_URL` (optional) replaces `https://api.telegram.org`, e.g. for a self-hosted Bot API server or tests.
- `watch` writes no CSV/JSON files; use `scan` for those. Progress and one summary line per cycle go to stderr.
- **Keep it running**: on a Linux server, use the systemd unit in [`deploy/dex-spread-watch.service`](deploy/dex-spread-watch.service)
  (install steps at its top; it restarts on failure and after reboots). On a laptop, run it in `tmux`/`screen`;
  it stops while the laptop sleeps.

## Development

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```
