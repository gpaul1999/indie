# CEX APIs for read-only price and deposit/withdraw data (Binance, OKX, Bybit, KuCoin, Gate)

- **Date**: 2026-12-26. Every source was accessed on this date.
- **Scope**: what feature 006 of `dex-spread` needs, read-only: (a) the CEX price of each deviating asset, (b) a
  "CEX route" estimate (buy on the cheap DEX chain → deposit on that network → withdraw on the dear chain's network or
  sell on the exchange), (c) DEX↔CEX comparison for every asset each 10-minute cycle. No orders, at most read-only keys.
- **How things were checked** (each claim carries one of these tags):
  - **[V]** read directly from a primary source downloaded in this session: an official docs repo on GitHub
    (`binance/binance-spot-api-docs` @ 2026-12-23, `bybit-exchange/docs` @ 2026-12-24) or an exchange's official SDK
    from PyPI (`binance-sdk-wallet` 14.2.0, `binance-connector` 3.13.0, `python-okx` 0.4.5, `kucoin-universal-sdk`
    1.3.2, `gate-api` 7.2.195). For SDKs, paths, auth flags, field names and signing code are [V]; prose limits are not.
  - **[S]** taken from a search-engine extract of the named primary page. The exchange hosts and doc sites
    (`*.binance.com`, `data-api.binance.vision`, `www.okx.com`, `api.bybit.com`, `*.kucoin.com`, `*.gate.com`,
    `api.gateio.ws`) are blocked by this container's proxy, so no live call or page fetch was possible.
  - **[3P]** third party only (community SDKs, forums, comparison sites). Low confidence.
  - **unverified**: no adequate source found.

---

## Summary

1. **Bulk best bid/ask for all spot symbols is public and one call per exchange** on all five [1][7][12][15][17][V]:
   Binance `GET /api/v3/ticker/bookTicker` (no params, weight 4 of 6 000/min/IP), OKX `GET /api/v5/market/tickers?instType=SPOT`,
   Bybit `GET /v5/market/tickers?category=spot`, KuCoin `GET /api/v1/market/allTickers` (weight 15), Gate
   `GET /api/v4/spot/tickers` (no `currency_pair`). Depth endpoints are public too; call them only for candidates.
2. **Contract address per network without any key: only KuCoin and Gate.** KuCoin `GET /api/v3/currencies` (all,
   public, weight 3) has per-chain `contractAddress`, `withdrawalMinFee`, `withdrawFeeRate`, `withdrawalMinSize`,
   `isDepositEnabled`, `isWithdrawEnabled`, `confirms` [15][V]. Gate `GET /api/v4/spot/currencies` (all, public) has
   per-chain `addr`, `deposit_disabled`, `withdraw_disabled`; `GET /api/v4/wallet/currency_chains?currency=X` (public)
   has `contract_address`, `is_deposit_disabled`, `is_withdraw_disabled` [17][V].
3. **Withdraw fee without a key: only KuCoin.** Gate's fee endpoint `GET /api/v4/wallet/withdraw_status` is signed
   [17][V]. Binance `GET /sapi/v1/capital/config/getall` [3][V], OKX `GET /api/v5/asset/currencies` [7][V][8][S] and
   Bybit `GET /v5/asset/coin/query-info` [10][V] are signed and return everything (contract, fee, min, flags,
   confirmations) in one call for all coins. A **read-only** key is enough in principle (they are GET/USER_DATA
   endpoints, no trade/withdraw permission); the exact permission label was not confirmed in a primary page.
4. **Signing**: Binance HMAC-SHA256 hex of the query string, `signature` + `timestamp` params, header `X-MBX-APIKEY`
   [4][V]. OKX Base64(HMAC-SHA256(ts+METHOD+path?query+body)), headers `OK-ACCESS-KEY/-SIGN/-TIMESTAMP/-PASSPHRASE`,
   ISO-8601 ms timestamp [7][V]. Bybit lowercase-hex HMAC-SHA256 of `ts+apiKey+recvWindow+query`, headers
   `X-BAPI-API-KEY/-TIMESTAMP/-SIGN/-RECV-WINDOW` [11][V]. KuCoin Base64 HMAC-SHA256 of `ts+METHOD+path+body`,
   passphrase itself HMAC-signed, `KC-API-KEY-VERSION: 3` [15][V]. Gate HMAC-SHA512 hex of
   `METHOD\npath\nquery\nsha512(body)\nts`, headers `KEY`, `Timestamp` (seconds), `SIGN` [17][V].
5. **Ticker symbols collide and are renamed; match by contract address.** Binance's own SDK example is exactly the
   case in our logs: coin `1MBABYDOGE`, network `BSC`, `contractAddress` `0xc748…e8de`, `denomination: 1000000`
   ("1 1MBABYDOGE = 1000000 BABYDOGE") [3][V]. So the multiplier is a field on Binance; elsewhere, detect it from a
   numeric prefix plus a price-ratio sanity check against the DEX price.
6. **Geo**: Bybit docs say US and Mainland-China IPs get HTTP 403 [11][V]. Binance returns HTTP 451 for restricted
   locations (US) [5][S]; for public market data Binance documents the key-less host `data-api.binance.vision` [1][2][V].
   KuCoin restricts US users [20][3P]. An EU or Asian (non-China) Contabo VPS should be fine for all five; verify
   with one call each from the VPS.
7. **Base spot taker fee is 0.10 % on all five at the lowest tier** [19][S/3P]. KuCoin's public `allTickers` even
   returns `takerFeeRate` and `takerCoefficient` per pair [15][V]; the others expose the account's real rate only
   through signed endpoints.
8. **Recommended shape for 006**: per 10-min cycle, 5 public bulk ticker calls (cheap); network/fee info cached
   (hourly) from KuCoin + Gate public, plus Binance/OKX/Bybit (+ Gate fee) only if the user supplies read-only keys;
   order-book depth only for the few pairs that pass a price filter.

---

## 1. Binance

**Base URLs** [1][V]: `https://api.binance.com`, `api-gcp`, `api1`–`api4.binance.com` (`api1`–`4` "better performance,
less stability"). Public market data only: `https://data-api.binance.vision` — documented as needing no API key and
serving `/api/v3/{depth,exchangeInfo,ticker,ticker/24hr,ticker/bookTicker,ticker/price,…}` [2][V]. Wallet (`/sapi`)
endpoints are only on `api.binance.com`.

**Bulk price** [1][V]: `GET /api/v3/ticker/bookTicker` — no params → all symbols as an array of
`{symbol, bidPrice, bidQty, askPrice, askQty}` (strings). Weight 2 for one symbol, **4 for all**. Optional
`symbolStatus=TRADING` drops non-trading symbols. (`/api/v3/ticker/24hr` without symbol costs 80.) Limits are per IP:
`REQUEST_WEIGHT` 6 000/min (example in `exchangeInfo`), 429 then 418 IP ban (2 min to 3 days) if ignored,
`X-MBX-USED-WEIGHT-1M` header and `Retry-After` [1][V].

**Depth** [1][V]: `GET /api/v3/depth?symbol=&limit=` default 100, max 7 500; weight 5 (1–100), 25 (101–500),
50 (501–1000), 250 (1001–5000), 500 (5001–7500). `limit=100` (weight 5) is enough to walk a few thousand USD.

**Symbols** [1][V]: `GET /api/v3/exchangeInfo` (weight 20) → `symbols[].{symbol, status, baseAsset, quoteAsset}`.
Symbols have no separator (`BTCUSDT`), so always split via `baseAsset`/`quoteAsset`. Quote assets to keep: USDT, USDC,
FDUSD (convert to USD via the stable's own pair if needed).

**Network info** [3][V]: `GET /sapi/v1/capital/config/getall` — USER_DATA (signed), weight 10, all coins in one call.
Per coin: `coin, name, depositAllEnable, withdrawAllEnable, trading, networkList[]`. Per network: `network`, `name`,
`isDefault`, `depositEnable`, `withdrawEnable`, `withdrawFee` (fixed, in coin units), `withdrawMin`, `withdrawMax`,
`withdrawIntegerMultiple`, `minConfirm`, `unLockConfirm`, `estimatedArrivalTime`, `busy`, `contractAddress`,
`contractAddressUrl`, `denomination`, `depositDesc`/`withdrawDesc`, `specialTips`. Doc page:
https://developers.binance.com/en/docs/catalog/core-trading-wallet/api/rest-api/capital#all-coins-information.
- SDK example values: `contractAddress` `0xc748673057861a797275cd8a068abb95a902e8de`, `contractAddressUrl`
  `https://bscscan.com/token/`, `denomination` 1000000 described as "1 1MBABYDOGE = 1000000 BABYDOGE" [3][V].
- Network ids: `BSC` is confirmed in the SDK [3][V]; the others (`ETH`, `BASE`, `ARBITRUM`, `OPTIMISM`, `MATIC`,
  `AVAXC`) are **unverified** here — read them from the response and map them once.
- **Key/permission**: signed GET; a default "Enable Reading" key should suffice (it is the default permission set)
  [6][S] — not confirmed on the endpoint page. Binance FAQ: system-generated keys without an IP whitelist can only be
  "Enable Reading" [6][S], which is exactly what we want.
- **Signing** [4][V]: params + `timestamp` (ms) [+ `recvWindow` ≤ 60 000] → `signature` = hex HMAC-SHA256(secret,
  query string), header `X-MBX-APIKEY`. RSA and Ed25519 keys are also supported [1][4][V].
- An undocumented website endpoint `https://www.binance.com/bapi/capital/v1/public/capital/getNetworkCoinAll`
  returns the same network list without a key, used by a community tool [22][3P]. Not an API product; do not rely on it.

**Fees**: base spot 0.10 % maker/taker (0.075 % paying in BNB) [19][3P]; real account rate via signed
`GET /api/v3/account/commission` (weight 20) [1][V].

**Geo**: HTTP 451 "Service unavailable from a restricted location according to 'b. Eligibility'" for US IPs, per
Binance's terms and its developer forum [5][S]. Some reports say cloud ranges are also blocked [5][3P]. Use
`data-api.binance.vision` for prices; `/sapi` must work from the VPS — test once.

## 2. OKX

**Base URL** [7][V]: `https://www.okx.com` (python-okx `API_URL`). Regional hosts `eea.okx.com` and `us.okx.com`
appear in a community SDK [9][3P]; OKX US is a separate entity with its own keys [21][S].

**Bulk price**: `GET /api/v5/market/tickers?instType=SPOT` (public) [7][V]. Fields `instId` (`BTC-USDT`), `last`,
`askPx`, `askSz`, `bidPx`, `bidSz`, `vol24h`, `volCcy24h`, `ts` [9][3P]. Rate limit 20 req/2 s per IP [8][S].

**Depth**: `GET /api/v5/market/books?instId=&sz=` (public) [7][V]; `sz` max 400, default 1; 40 req/2 s [8][S].

**Symbols**: `GET /api/v5/public/instruments?instType=SPOT` (public) [7][V] → `baseCcy`/`quoteCcy` (field names [3P]).

**Network info**: `GET /api/v5/asset/currencies[?ccy=]` — private (signed) [7][V]; 6 req/s per user id [8][S];
without a key it returns HTTP 401 [22][3P]. One row per currency-chain: `ccy`, `chain` (format `CCY-Network`, e.g.
`USDT-ERC20` — format **unverified**), `ctAddr`, `canDep`, `canWd`, `canInternal`, `minDep`, `minWd`, `maxWd`,
`wdTickSz`, `fee`, `minFee`, `maxFee`, `minFeeForCtAddr`, `maxFeeForCtAddr`, `burningFeeRate`, `needTag`, `mainNet`,
`minDepArrivalConfirm`, `minWdUnlockConfirm` [9][3P], consistent with the doc extract (`ctAddr` = contract address,
`canDep`, `minWd`, `burningFeeRate` "0.05 = 5 %") [8][S]. Which of `fee` / `minFee` is authoritative today is
**unverified**; read both. Permission: read-only should suffice (the funding "Read" permission) [8][S], unconfirmed.

**Signing** [7][V]: `OK-ACCESS-SIGN` = Base64(HMAC-SHA256(secret, timestamp + METHOD + requestPath(+query) + body));
`OK-ACCESS-TIMESTAMP` ISO-8601 UTC with ms (`2026-12-26T10:00:00.000Z`); plus `OK-ACCESS-KEY`,
`OK-ACCESS-PASSPHRASE` (the passphrase chosen at key creation, sent in clear), `Content-Type: application/json`.

**Fees**: base taker 0.10 % (maker 0.08 %) [19][3P]; account rate via signed `GET /api/v5/account/trade-fee` [7][V].

## 3. Bybit

**Base URLs** [11][V]: `https://api.bybit.com`, `https://api.bytick.com`. Local sites have their own hosts
(`api.bybit.tr`, `.kz`, `.ge`, `.ae`, `.id`, `api.bybit.eu` for EEA-site accounts — broker use only). An account on
the global site uses `api.bybit.com` regardless of VPS location.

**Bulk price** [12][V]: `GET /v5/market/tickers?category=spot` (public, no `symbol` → all). Spot fields: `symbol`,
`bid1Price`, `bid1Size`, `ask1Price`, `ask1Size`, `lastPrice`, `volume24h`, `turnover24h`, `usdIndexPrice`, ….
**Depth** [12][V]: `GET /v5/market/orderbook?category=spot&symbol=&limit=` — spot `limit` 1–1000, default 1.
**Limits** [13][V]: 600 requests / 5 s per IP across `api.bybit.com`; "403, access too frequent" → stop and wait ≥ 10 min.
**Symbols**: `GET /v5/market/instruments-info?category=spot` (no pagination for spot) → `baseCoin`/`quoteCoin` [12][V].

**Network info** [10][V]: `GET /v5/asset/coin/query-info[?coin=]` — signed (example shows `X-BAPI-*` headers);
5 req/s [13][V]. `rows[].{name, coin, chains[]}`; per chain: `chain` (e.g. `ETH`, `MANTLE`), `chainType`
(`Ethereum`), `confirmation` (deposit credit), `safeConfirmNumber` (withdrawable), `withdrawFee` (empty ⇒ no
withdrawal), `withdrawPercentageFee` (0.022 = 2.2 %), `depositMin`, `withdrawMin`, `withdrawMax` (-1 = no limit),
`minAccuracy`, `chainDeposit`/`chainWithdraw` (`"1"` normal, `"0"` suspended), `contractAddress` (`""` = native).
Keys can be created read-only (`readOnly: 1`) [14][V]; whether coin-info needs a specific permission group is
**unverified** (no permission noted on the page).

**Signing** [11][V]: GET string `timestamp + apiKey + recvWindow + queryString`, HMAC-SHA256 → lowercase hex (or RSA
→ base64); headers `X-BAPI-API-KEY`, `X-BAPI-TIMESTAMP` (ms), `X-BAPI-SIGN`, `X-BAPI-RECV-WINDOW` (default 5000);
valid if `server_time - recv_window <= timestamp < server_time + 1000`.

**Fees**: base spot 0.10 % [19][S/3P]; account rate via signed `GET /v5/account/fee-rate?category=spot` [14][V].
**Geo** [11][V]: "IP addresses located in the US or Mainland China are restricted and will return a 403 Forbidden".
**Symbol quirk**: numeric-prefix names exist at least on derivatives (`1000000BABYDOGEUSDT`, base coin
`1000000BABYDOGE`) [14][V]; spot naming for such tokens **unverified**.

## 4. KuCoin

**Base URL** [15][V]: `https://api.kucoin.com` (SDK `GLOBAL_API_ENDPOINT`). The SDK's endpoint metadata tables give
channel, permission and weight per endpoint [15][V]:

| Endpoint | Channel / permission | Weight |
|---|---|---|
| `GET /api/v1/market/allTickers` | PUBLIC / none | 15 |
| `GET /api/v1/market/orderbook/level2_{20\|100}?symbol=` | PUBLIC / none | 2 |
| `GET /api/v3/market/orderbook/level2` (full) | PRIVATE / General | 3 |
| `GET /api/v3/currencies` and `/api/v3/currencies/{currency}[?chain=]` | PUBLIC / none | 3 |
| `GET /api/v2/symbols` | PUBLIC / none | — |
| `GET /api/v1/withdrawals/quotas` | PRIVATE / General | — |
| `GET /api/v1/trade-fees`, `/api/v1/base-fee` | PRIVATE / General | — |

Public pool: 2 000 weight / 30 s per IP [16][S].

**Bulk price** [15][V]: `allTickers` → `data.ticker[]` with `symbol` (`BTC-USDT`), `symbolName` (changes on rename),
`buy` (best bid), `bestBidSize`, `sell` (best ask), `bestAskSize`, `last`, `vol`, `volValue`, `takerFeeRate`,
`makerFeeRate`, `takerCoefficient` (0 ⇒ no fee). Snapshot refreshed every 2 s.

**Network info** [15][V]: currency `currency` ("never changes"), `name`/`fullName` (change on rename), `chains[]`:
`chainId` (e.g. `eth`, `kcc`, `btc`), `chainName`, `contractAddress`, `isDepositEnabled`, `isWithdrawEnabled`,
`withdrawalMinFee` ("minimum fees charged for withdrawal"), `withdrawFeeRate`, `withdrawalMinSize`, `depositMinSize`,
`confirms`, `preConfirms`, `withdrawPrecision`, `maxWithdraw`, `needTag`. **All of it is public**, the only exchange
where contract + fee + flags + confirmations come without a key. Fee model probably `max(withdrawalMinFee,
rate × amount)` — **unverified**; most EVM tokens show rate 0. Exact `chainId`s for BSC/Arbitrum/OP/Polygon/Avalanche/
Base are **unverified**.

**Signing** [15][V]: `KC-API-SIGN` = Base64(HMAC-SHA256(secret, timestamp + METHOD + path(+query) + body));
`KC-API-PASSPHRASE` = Base64(HMAC-SHA256(secret, passphrase)); `KC-API-TIMESTAMP` ms; `KC-API-KEY`;
`KC-API-KEY-VERSION: 3`. Not needed for 006.

**Fees**: base spot 0.10 % [19][S]; the public tickers already carry per-pair rates [15][V].
**Geo**: terms list the US as restricted, US IPs blocked [20][3P].

## 5. Gate

**Base URL** [17][V]: `https://api.gateio.ws/api/v4` (SDK default; testnet `fx-api-testnet.gateio.ws`). Auth flags
below are from the SDK's `auth_settings` (empty = public) [17][V]:

| Endpoint | Auth |
|---|---|
| `GET /spot/tickers` (no `currency_pair` → all) | public |
| `GET /spot/order_book?currency_pair=&limit=&interval=0` | public |
| `GET /spot/currency_pairs` | public |
| `GET /spot/currencies` | public |
| `GET /wallet/currency_chains?currency=` | public |
| `GET /wallet/withdraw_status[?currency=]` | signed (`apiv4`) |
| `GET /spot/fee`, `GET /wallet/fee` | signed |

**Bulk price** [17][V]: tickers `currency_pair` (`BTC_USDT`), `last`, `lowest_ask`, `lowest_size`, `highest_bid`,
`highest_size`, `base_volume`, `quote_volume`. Depth `limit` max is **unverified**. Rate limits: older help guide
200 req/10 s per endpoint per IP; newer docs show 900 req/s for spot public [18][S] — use the stricter one.

**Network info** [17][V]:
- `/spot/currencies` (all currencies, one call): `currency`, `delisted`, `deposit_disabled`, `withdraw_disabled`,
  `withdraw_delayed`, `trade_disabled`, `chain` (main chain), `chains[]` = `{name, addr ("token address"),
  withdraw_disabled, withdraw_delayed, deposit_disabled}`.
- `/wallet/currency_chains?currency=X` (per currency): `chain`, `name_en`, `contract_address`, `is_disabled`,
  `is_deposit_disabled`, `is_withdraw_disabled` (0/1 ints), `decimal`, `is_tag`. Gate says it does not announce
  per-network status changes; check this endpoint before deposit/withdraw. Not supported for "tokens with low
  liquidity or extremely low value".
- `/wallet/withdraw_status` (signed, all currencies in one call): `withdraw_fix_on_chains` (map chain → fixed fee),
  `withdraw_percent_on_chains`, `withdraw_fix`, `withdraw_percent`, `withdraw_amount_mini`, `withdraw_eachtime_limit`,
  `withdraw_day_limit(_remain)`.
- No confirmations field in either public endpoint (**unverified** elsewhere). Chain names (`ETH`, `BSC`, …)
  **unverified** beyond the field docs.

**Signing** [17][V]: `SIGN` = hex HMAC-SHA512(secret, `METHOD\n/api/v4/path\nquery\nhex(SHA512(body))\ntimestamp`),
headers `KEY`, `Timestamp` (Unix seconds), `SIGN`. Key permission for `withdraw_status`: a read-only wallet key
should suffice — **unverified**.

**Fees**: VIP0 spot 0.10 % maker/taker (Gate's own learn article) [19][S].

## 6. Mapping an on-chain token to an exchange currency

- Ticker symbols collide (many "PEPE"/"BABYDOGE"/bridged copies) and get renamed (KuCoin keeps `currency` stable but
  changes `name` [15][V]; Binance moved BABYDOGE to `1MBABYDOGE` [3][V]). **Map by (network → chain id, contract
  address)**, never by symbol alone.
- Public contract data: **KuCoin** (`/api/v3/currencies`, all coins) and **Gate** (`/spot/currencies`, all coins;
  `/wallet/currency_chains` per coin). With a read-only key: **Binance** (`getall`), **OKX** (`asset/currencies`),
  **Bybit** (`coin/query-info`) — each one call for all coins.
- Each exchange names networks differently (Binance `BSC`, Bybit `ETH`/`chainType` "Ethereum", KuCoin `eth`,
  OKX `CCY-Network`, Gate chain codes). Keep a small per-exchange table network-name → EVM chain id, filled from the
  first real response on the VPS; unknown names are skipped and logged. An address alone is not enough because the
  same address can exist on several chains.
- Without a key for Binance/OKX/Bybit, fall back to symbol matching **only** when the CEX price is within a sanity band
  of the DEX price, and mark the result "symbol match, unverified contract" in the message.
- Multipliers: Binance gives `denomination` [3][V]. Elsewhere, if `baseAsset` starts with `1000`, `10000`, `1000000`
  or `1M` and CEX/DEX price ≈ that factor, divide; otherwise reject the match.
- Refresh network data hourly, not every cycle: it changes rarely and the signed endpoints have per-second limits
  (OKX 6/s, Bybit 5/s, Binance weight 10).

## 7. What could not be verified here

- No live response from any exchange (all hosts blocked): actual network names for our 7 chains, whether
  BABYDOGE-type tokens are present, real latency/limits from the VPS.
- OKX field list comes from a community SDK and search extracts, not the OKX page; OKX `chain` naming format.
- Exact API-key permission each signed endpoint needs (Binance/OKX/Bybit/Gate): believed read-only, not confirmed.
- Gate depth `limit` max, Gate current rate-limit table, KuCoin withdraw-fee formula.
- Fee tiers come from search extracts and comparison sites; official fee pages were not opened.

---

## Sources

1. Binance spot API docs, `rest-api.md` (base endpoints, limits, `exchangeInfo`, `depth`, `ticker/bookTicker`, `account/commission`), repo @ 2026-12-23: https://github.com/binance/binance-spot-api-docs/blob/master/rest-api.md [V]
2. Binance spot API docs, Market Data Only URLs: https://github.com/binance/binance-spot-api-docs/blob/master/faqs/market_data_only.md [V]
3. `binance-sdk-wallet` 14.2.0 (PyPI), `rest_api/api/capital_api.py` and `models/all_coins_information_response_inner*.py`: https://pypi.org/project/binance-sdk-wallet/ ; doc page https://developers.binance.com/en/docs/catalog/core-trading-wallet/api/rest-api/capital#all-coins-information [V]
4. `binance-connector` 3.13.0 (PyPI), `binance/api.py`, `binance/lib/authentication.py`, `binance/spot/_wallet.py`: https://pypi.org/project/binance-connector/ [V]
5. Binance prohibited countries and HTTP 451 reports: https://www.binance.com/en/legal/list-of-prohibited-countries , https://dev.binance.vision/t/api-error-451-unavailable-for-legal-reasons/13828 , https://community.vercel.com/t/binance-api-calls-on-vercel/29895 [S][3P]
6. Binance FAQ, How to create API keys (Enable Reading, IP restriction): https://www.binance.com/en-GB/support/faq/360002502072 [S]
7. `python-okx` 0.4.5 (PyPI, official OKX SDK), `okx/consts.py`, `okx/utils.py`, `okx/Funding.py`, `okx/MarketData.py`: https://pypi.org/project/python-okx/ [V]
8. OKX API v5 docs (Get currencies, tickers, books, rate limits): https://www.okx.com/docs-v5/en/#funding-account-rest-api-get-currencies [S]
9. `okx-api` 3.4.0 (npm, community SDK by tiagosiebler), `types/rest/response/private-funding.d.ts`, `public-data.d.ts`, `util/requestUtils.js`: https://www.npmjs.com/package/okx-api [3P]
10. Bybit V5 docs, Get Coin Info (`docs/v5/asset/coin-info.mdx`), repo @ 2026-12-24: https://bybit-exchange.github.io/docs/v5/asset/coin-info , https://github.com/bybit-exchange/docs [V]
11. Bybit V5 docs, Integration guidance (base URLs, auth, geo): https://bybit-exchange.github.io/docs/v5/guide [V]
12. Bybit V5 docs, Get Tickers / Get Orderbook / Instruments Info: https://bybit-exchange.github.io/docs/v5/market/tickers , https://bybit-exchange.github.io/docs/v5/market/orderbook , https://bybit-exchange.github.io/docs/v5/market/instrument [V]
13. Bybit V5 docs, Rate limit: https://bybit-exchange.github.io/docs/v5/rate-limit [V]
14. Bybit V5 docs, Fee rate / API key info / account instruments: https://bybit-exchange.github.io/docs/v5/account/fee-rate , https://bybit-exchange.github.io/docs/v5/user/apikey-info , https://bybit-exchange.github.io/docs/v5/account/instrument [V]
15. `kucoin-universal-sdk` 1.3.2 (PyPI, official), `generate/spot/market/api_market.py` (+ metadata tables, models, tests), `generate/account/withdrawal/api_withdrawal.py`, `generate/account/fee/api_fee.py`, `internal/infra/default_signer.py`, `model/constants.py`: https://pypi.org/project/kucoin-universal-sdk/ [V]
16. KuCoin API docs, Rate limit: https://www.kucoin.com/docs-new/rate-limit [S]
17. `gate-api` 7.2.195 (PyPI, official), `gate_api/api/spot_api.py`, `wallet_api.py`, `models/{currency,spot_currency_chain,currency_chain,withdraw_status,ticker,currency_pair}.py`, `api_client.py`, `configuration.py`: https://pypi.org/project/gate-api/ ; docs https://www.gate.com/docs/developers/apiv4/en/ [V]
18. Gate API v4 frequency limits: https://www.gate.com/docs/developers/apiv4/en/ , https://www.gate.com/fr-eu/docs/developers/apiv4/ , https://www.gate.com/help/guide/common/17521/how-to-utilize-api [S]
19. Spot fee tiers: Bybit https://www.bybit.com/en/help-center/article/Trading-Fee-Structure [S]; KuCoin https://www.kucoin.com/support/48142946141635 [S]; Gate https://www.gate.com/learn/articles/best-low-fee-crypto-exchanges [S]; comparisons https://crypto.news/maker-and-taker-fees-compared-across-8-crypto-exchanges/ , https://beincrypto.com/learn/crypto-exchange-fees [3P]
20. KuCoin restricted countries: https://www.datawallet.com/crypto/kucoin-restricted-countries , https://www.gncrypto.news/news/can-you-use-kucoin-in-the-us/ [3P]
21. OKX U.S. licenses (OKX US is a separate entity): https://www.okx.com/en-gb/help/us-licenses [S]
22. `manifoldor/crypto` (community tool; Binance `bapi` public endpoint, OKX 401 note), repo @ 2026-10-14: https://github.com/manifoldor/crypto [3P]
