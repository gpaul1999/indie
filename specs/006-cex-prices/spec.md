# Feature 006: CEX prices, CEX route and DEX↔CEX opportunities

**Status**: implemented 2026-12-26 (approved by user "Duyệt, code 006"); live check pending (V601–V602) · **Builds on**: 003, 004, 005 · **Date**: 2026-12-26 ·
**Research**: [docs/research/2026-12-cex-apis.md](../../docs/research/2026-12-cex-apis.md)

## Goal
Next to the DEX prices, show what the same token costs on centralized exchanges, and use the exchanges as a
second way to move value: (1) the CEX price of every pair `watch` sends, (2) a **CEX route** for cross-chain
pairs (buy on the cheap DEX, deposit to the exchange on that chain, withdraw on the dear chain, sell on the
dear DEX), useful when LI.FI refuses the token (BABYDOGE, 2026-12-25), and (3) new **DEX↔CEX** opportunities
(buy on a DEX, sell on the exchange, or the reverse). **Observe only**: no order, transfer or withdrawal is
ever made on an exchange, and the 005 executor never acts on a CEX estimate.

## Request (user, 2026-12-26)
- For deviating pairs, besides the DEX check, show the CEX price.
- "The spread may be large but the bridge does not support the token; what if we withdraw from an exchange?"

### Answers to the planning questions (2026-12-26)
| # | Question | Answer |
|---|---|---|
| 1 | Scope | **CEX price + CEX-route estimate**, read-only (no trading API key) |
| 2 | Exchanges | **Binance, OKX, Bybit, KuCoin, Gate** |
| 3 | DEX↔CEX opportunities | **Yes**, also look for buy-on-DEX / sell-on-CEX and the reverse |

## Defaults chosen (to review)
| # | Question | Default | Why |
|---|---|---|---|
| D1 | Token identity | A DEX token matches an exchange coin only by **(network → chain id, contract address)**, never by ticker. Network names are mapped per exchange in `scan.toml` (`[cex.<exchange>.networks]`, e.g. `BSC = "bnb"`); unknown names are logged once per refresh so the table can be fixed from the VPS log | Tickers collide and get renamed (Binance `1MBABYDOGE`); the same address can exist on several chains (research §6) |
| D2 | Keys | **KuCoin and Gate work without a key** (contract, flags; KuCoin also withdraw fee). **Binance, OKX, Bybit** give contracts and fees only to a signed call: they are used only when a **read-only** key is in env (`BINANCE_API_KEY`/`_SECRET`, `OKX_API_KEY`/`_SECRET`/`_PASSPHRASE`, `BYBIT_API_KEY`/`_SECRET`); `GATE_API_KEY`/`_SECRET` optionally adds Gate's withdraw fees. Without a key that exchange is off, and the startup message says so | Matching by ticker without the contract would be wrong too often; read-only keys cannot trade or withdraw |
| D3 | Price | Best **bid/ask** from each exchange's public bulk ticker (one call per exchange per cycle), quote USDT or USDC taken as 1 USD (like the scan's stables). A multiplier coin (`1MBABYDOGE`, `1000SATS`) uses Binance's `denomination`, else the numeric prefix; the suspect filter rejects any wrong scale | Research §1–§5 |
| D4 | Dead markets | Ignore a CEX pair with 24 h volume below `cex.min_volume_usd = 50000` | A stale book shows fake spreads |
| D5 | DEX↔CEX candidates | Per asset and exchange: the deepest DEX pool (TVL ≥ `min_tvl_usd`) vs the CEX mid; spread ≥ `min_spread_bps` and ≤ `suspect_spread_bps`, as for DEX pairs. Direction A (DEX cheap): buy on DEX → deposit on that chain → sell at the CEX bid. Direction B (CEX cheap): buy at the CEX ask → withdraw on that chain → sell on DEX. Needs the deposit (A) or withdraw (B) flag on, on that network | Same thresholds as today; only transfers the exchange allows |
| D6 | Estimate | Same size ladder (`trade_sizes_usd`). DEX side: QuoterV2 + gas, as in 004. CEX side: walk the order book (depth fetched only for candidates, ≤ `cex.max_depth_calls = 30` per exchange per cycle), taker fee `cex.taker_fee_bps = 10`, withdraw fee (B, or the route), one ERC-20 transfer gas for the deposit (A, or the route). Unknown fee → "chưa đủ chi phí", as today | Mirrors 004; never counts an unknown cost as zero |
| D7 | CEX route (DEX↔DEX cross-chain) | For a cross-chain pair, also estimate the route through each exchange that has the token on **both** networks with deposit on (low) and withdraw on (high). The best one is shown under the LI.FI result. A pair is sent if the LI.FI estimate **or** the CEX route is profitable. LI.FI "deny list" no longer blocks alone: the transfer probe decides (a taxed token also loses on the deposit); without a profitable route the pair stays "🚫 bỏ qua" as now | Answers 1 and the BABYDOGE case |
| D8 | Time | Show the deposit confirmations (when the exchange gives them); no price-move risk model in v1 | A deposit + withdrawal takes minutes; the user judges |
| D9 | Refresh | Coin/network data cached and refreshed every `cex.refresh_secs = 3600`; tickers once per cycle, read after the scan finishes (fresh for DEX↔CEX); DEX↔DEX lines use the same snapshot of the previous cycle if the new one is not in yet | Network data changes rarely; signed endpoints have low limits |
| D10 | Execution | The 005 executor sees only the LI.FI estimate; DEX↔CEX and CEX-route estimates are labelled "chỉ quan sát" | Trading on exchanges needs a key that can withdraw: a separate decision |

## Requirements
- **FR-601**: `[cex]` in `scan.toml`: `enabled` (list of exchanges, default all five), `min_volume_usd`,
  `taker_fee_bps`, `max_depth_calls`, `refresh_secs`, and per exchange a `networks` table (exchange network name
  → chain key). Validated at load: known exchanges, known chain keys. Off entirely when `enabled = []`.
- **FR-602**: Keys come only from env (or the gitignored `.env`); they, their signatures and signed URLs never
  appear in logs, Telegram, errors or files. The program calls only market-data and coin-info **GET**
  endpoints; no order, transfer or withdrawal endpoint exists in the code. Constitution v2.1.0 adds this rule.
- **FR-603**: Per cycle, one bulk ticker call per enabled exchange; a failed exchange is skipped and logged
  (that cycle has no price from it), never fatal.
- **FR-604**: Every message `watch` sends for a DEX↔DEX pair gets one line with the CEX mid per exchange that
  matches the asset on either chain (D1), e.g. `🏦 Sàn: KuCoin 0.0000000002310 · Gate 0.0000000002290 USD`.
- **FR-605**: Cross-chain pairs get the CEX route estimate (D7): exchange, deposit network and confirmations,
  withdraw network and fee, net profit, "chỉ quan sát".
- **FR-606**: DEX↔CEX opportunities (D5–D6) are estimated after each scan and sent, like DEX pairs, only when
  profitable or blocked by the probe: one message with both sides (DEX venue as today; exchange, pair, bid/ask,
  24 h volume) and the estimate. They count in the silent cycle line (`· N cặp DEX↔sàn`).
- **FR-607**: The 005 executor never acts on DEX↔CEX or CEX-route estimates (D10).

## Success criteria
- **SC-601**: Unit tests with recorded JSON from each exchange (built from the official docs/SDK examples):
  ticker parsing, network/contract matching, multiplier, order-book walk, fees, signing (against the docs'
  example signatures where given), no key in any error.
- **SC-602**: Anvil e2e with a mock exchange server: a DEX↔CEX pair in each direction and a CEX route for a
  token LI.FI refuses, with the expected messages; the executor ignores them.
- **SC-603**: On the VPS: one cycle reaches all five exchanges (or logs why not), the network tables are
  completed from the logged names, and a real pair shows CEX prices (V601–V602).

## Out of scope (v1)
Orders, deposits or withdrawals on exchanges; futures/perp prices; non-USD quote pairs (BTC, ETH); funding
rates; a price-move model for the transfer time; exchanges beyond the five.

## Decided during implementation (2026-12-26)
- DEX↔CEX candidates compare the DEX price with the exchange's **executable** side (bid when the DEX is cheaper,
  ask when the exchange is), not the mid: fewer false candidates. The price line shows the mid.
- Binance tickers come from `/api/v3/ticker/24hr` (weight 80, has the volume) on `data-api.binance.vision`.
- Withdrawal fee "minimum + rate" (KuCoin, Bybit, Gate) is taken as the sum: an upper bound.
- Tickers are read twice per cycle: before the scan (DEX pair price lines) and after it (DEX↔CEX).

## Validation log
| Date | Check | Result |
|---|---|---|
| 2026-12-26 | Unit tests (parsers, signing vs Binance docs example and independent HMACs, matching, book walk, fees, messages) | 177 pass (whole crate) |
| 2026-12-26 | Anvil e2e `route` (LI.FI deny, KuCoin route) | Pass: route +8.49 USD shown, not blocked, no trade |
| 2026-12-26 | Anvil e2e `dexcex_a` / `dexcex_b` | Pass: +43.39 USD (buy DEX, sell KuCoin) / +77.20 USD (buy KuCoin, withdraw 0.5 UNI, sell DEX) |
| 2026-12-26 | 005 regression e2e same, cross, tax, trap, dry with exchanges on | Pass: +9.35 / +10.66 / blocked / −26.82 sold back / dry-run plan |
