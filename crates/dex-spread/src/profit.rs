//! Estimated profit of executing a deviation (specs/004): buy on the cheaper pool, bridge when the
//! venues are on different chains, sell on the dearer pool. Swap outputs come from each DEX's QuoterV2,
//! the same simulation DEX interfaces show as "you receive" (research R1), for every size in
//! `settings.trade_sizes_usd`; the most profitable size is reported. Exact integer math throughout.

use std::collections::BTreeMap;

use alloy::primitives::{Address, I256, U256, U512, aliases::U24, ruint::UintTryFrom};
use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use alloy::sol_types::SolCall;
use anyhow::{Context as _, Result};
use tokio::sync::{OnceCell, Semaphore};

use crate::cex::opportunity::CexDeviation;
use crate::cex::{Cex, Exchange, Market, Network, WithdrawFee};
use crate::dex::IQuoterV2;
use crate::fees::{self, BridgeQuote, GasContext, Lifi};
use crate::price::{UsdPrice, one_usd};
use crate::scan::config::{ScanChain, ScanConfig};
use crate::scan::deviation::{Deviation, DeviationKind};
use crate::scan::valuation::VenuePrice;

/// Estimates running at once per `watch` process; each one makes a few RPC calls on two chains.
const MAX_CONCURRENT_ESTIMATES: usize = 4;

/// TickMath bounds (identical in Uniswap and PancakeSwap v3). A quote with `sqrtPriceLimitX96 = 0`
/// that ends at `MIN + 1` or `MAX - 1` ran out of liquidity before using the whole input (research R1).
const MIN_SQRT_RATIO: u64 = 4_295_128_739;
const MAX_SQRT_RATIO: &str = "1461446703485210103287273052203988822378723970342";

/// One quoted swap, in token base units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swap {
    pub amount_in: U256,
    pub amount_out: U256,
    /// QuoterV2 `gasEstimate` of the pool swap (router overhead is added by `fees::swap_gas_usd`).
    pub pool_gas: u64,
}

/// What happened to the bridge leg of the best trade.
#[derive(Debug, Clone, PartialEq)]
pub enum Bridge {
    /// Same-chain deviation: nothing to bridge.
    NotNeeded,
    /// LI.FI quote for the exact amount bought; `Trade::sell` was quoted again with what arrives.
    Quoted(BridgeQuote),
    /// Not asked: the trade already loses before bridging, a bridge can only add cost.
    NotAsked,
    /// LI.FI gave no usable quote; the trade's numbers exclude the bridge.
    Failed(String),
}

/// One trade size, fully valued.
#[derive(Debug, Clone, PartialEq)]
pub struct Trade {
    pub size_usd: u64,
    /// Low pool's quote token → asset.
    pub buy: Swap,
    /// Asset (on the high chain) → high pool's quote token.
    pub sell: Swap,
    pub bridge: Bridge,
    pub in_usd: UsdPrice,
    pub out_usd: UsdPrice,
    /// `None` when that chain's gas could not be priced; the reason is in `notes`.
    pub gas_low_usd: Option<UsdPrice>,
    pub gas_high_usd: Option<UsdPrice>,
    /// `out_usd − in_usd −` every known cost (gas, bridge extra).
    pub net_usd: I256,
    /// Costs that could not be counted, for the message.
    pub notes: Vec<String>,
}

/// Result for one deviation: the best trade, or why none could be estimated.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    /// Smallest and largest size tried, whole USD.
    pub sizes: (u64, u64),
    pub result: Result<Trade, String>,
    /// The quotes look profitable but the asset must not be traded: LI.FI refuses it, or the transfer
    /// probe saw a tax or a blocked transfer. Never profitable, never complete.
    pub blocked: Option<String>,
    /// specs/006: the asset's spot markets on the exchanges (either chain, one per exchange), for the
    /// price line.
    pub cex: Vec<Market>,
    /// specs/006 D7, cross-chain only: the best route through an exchange instead of LI.FI, or why none
    /// works; `None` when no exchange lists the token on both chains. Observe only (FR-607).
    pub cex_route: Option<Result<CexRoute, String>>,
}

/// Buy on the low pool, deposit to the exchange on the low chain, withdraw on the high chain, sell on
/// the high pool (specs/006 D7).
#[derive(Debug, Clone, PartialEq)]
pub struct CexRoute {
    pub exchange: Exchange,
    pub coin: String,
    /// Deposit confirmations the exchange waits for, when it says.
    pub confirms: Option<u32>,
    /// Asset base units (high chain) taken by the withdrawal fee; `None` when the exchange gave no fee.
    pub fee_units: Option<U256>,
    /// Gas of the deposit transfer on the low chain; `None` when it could not be priced.
    pub deposit_gas_usd: Option<UsdPrice>,
    /// What arrives, sold on the high pool.
    pub sell: Swap,
    pub out_usd: UsdPrice,
    /// `out_usd − in_usd −` buy gas, deposit gas, sell gas (the fee is already out of `sell`).
    pub net_usd: I256,
}

/// One size of a DEX↔CEX trade (specs/006 D6), observe only.
#[derive(Debug, Clone, PartialEq)]
pub struct CexTrade {
    pub size_usd: u64,
    /// Quote token → asset on the DEX (DEX cheaper) or asset → quote token (exchange cheaper).
    pub swap: Swap,
    /// Asset base units deposited to (DEX cheaper) or bought on (exchange cheaper) the exchange.
    pub units: U256,
    /// Withdrawal fee in asset base units (exchange cheaper); `None` when not needed or not known.
    pub fee_units: Option<U256>,
    pub in_usd: UsdPrice,
    pub out_usd: UsdPrice,
    /// DEX swap gas, plus the deposit transfer when the DEX is cheaper; `None` if not priced.
    pub gas_usd: Option<UsdPrice>,
    pub net_usd: I256,
    /// Costs that could not be counted.
    pub notes: Vec<String>,
}

/// Result for one DEX↔CEX candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct CexEstimate {
    pub sizes: (u64, u64),
    pub result: Result<CexTrade, String>,
    /// The transfer probe saw a tax or a blocked transfer on the DEX pool.
    pub blocked: Option<String>,
}

impl CexEstimate {
    pub fn is_profitable(&self) -> bool {
        self.blocked.is_none() && matches!(&self.result, Ok(t) if t.net_usd > I256::ZERO)
    }
}

/// DEX cheaper: `buy` on the DEX, deposit what it returns, sell into `bids` after the taker fee.
/// `None` if the book cannot take it.
pub fn value_dex_to_cex(
    size_usd: u64,
    buy: Swap,
    v: &VenuePrice,
    bids: &crate::cex::book::Side,
    unit: U256,
    taker_bps: u32,
    gas_usd: Option<UsdPrice>,
) -> Option<CexTrade> {
    let sold = crate::cex::book::sell_into(bids, buy.amount_out, unit)?;
    let out_usd = crate::cex::book::after_fee(sold, taker_bps);
    let in_usd = amount_to_usd(buy.amount_in, v.quote_token.decimals, v.quote_usd);
    Some(CexTrade {
        size_usd,
        swap: buy,
        units: buy.amount_out,
        fee_units: None,
        in_usd,
        out_usd,
        gas_usd,
        net_usd: net_of(out_usd, in_usd, gas_usd),
        notes: Vec::new(),
    })
}

/// Exchange cheaper: `units` bought for `size_usd`, `fee_units` withdrawn away, the rest sold on the DEX.
pub fn value_cex_to_dex(
    size_usd: u64,
    units: U256,
    fee_units: Option<U256>,
    sell: Swap,
    v: &VenuePrice,
    gas_usd: Option<UsdPrice>,
) -> CexTrade {
    let in_usd = U256::from(size_usd) * one_usd();
    let out_usd = amount_to_usd(sell.amount_out, v.quote_token.decimals, v.quote_usd);
    CexTrade {
        size_usd,
        swap: sell,
        units,
        fee_units,
        in_usd,
        out_usd,
        gas_usd,
        net_usd: net_of(out_usd, in_usd, gas_usd),
        notes: Vec::new(),
    }
}

/// Gas of one ERC-20 transfer (the deposit to the exchange), a typical upper value.
pub const DEPOSIT_GAS: u64 = 65_000;

/// Asset base units left after a withdrawal fee of `fee.fixed` coin units (`multiplier` tokens each, of
/// `decimals`) plus `fee.rate` of the amount, both rounded up. `None` if the fee takes everything.
pub fn after_withdraw(
    units: U256,
    fee: &WithdrawFee,
    multiplier: U256,
    decimals: u8,
) -> Option<U256> {
    let unit = multiplier.checked_mul(U256::from(10u8).pow(U256::from(decimals)))?;
    let fixed = fee.fixed.times(unit, true)?;
    let rate = fee.rate.times(units, true)?;
    units
        .checked_sub(fixed.checked_add(rate)?)
        .filter(|left| !left.is_zero())
}

/// Value the route: the trade's buy and gas, the deposit gas, and the sell of what arrived.
pub fn value_route(
    trade: &Trade,
    net: &Network,
    fee_units: Option<U256>,
    deposit_gas_usd: Option<UsdPrice>,
    sell: Swap,
    high: &VenuePrice,
) -> CexRoute {
    let out_usd = amount_to_usd(sell.amount_out, high.quote_token.decimals, high.quote_usd);
    let costs = [trade.gas_low_usd, trade.gas_high_usd, deposit_gas_usd];
    CexRoute {
        exchange: net.exchange,
        coin: net.coin.clone(),
        confirms: None,
        fee_units,
        deposit_gas_usd,
        sell,
        out_usd,
        net_usd: net_of(out_usd, trade.in_usd, costs.into_iter().flatten()),
    }
}

impl Estimate {
    /// Worth alerting on: a trade was found and nets more than it costs.
    pub fn is_profitable(&self) -> bool {
        self.blocked.is_none()
            && (matches!(&self.result, Ok(t) if t.net_usd > I256::ZERO) || self.route_profitable())
    }

    /// The CEX route nets more than it costs (specs/006 D7).
    pub fn route_profitable(&self) -> bool {
        matches!(&self.cex_route, Some(Ok(r)) if r.net_usd > I256::ZERO)
    }

    /// Every cost of the best trade was priced: no unpriced gas, and the bridge (if any) was quoted.
    /// Only a complete estimate may be executed (specs/005 FR-502).
    pub fn is_complete(&self) -> bool {
        self.blocked.is_none()
            && matches!(&self.result, Ok(t) if t.notes.is_empty()
            && matches!(t.bridge, Bridge::NotNeeded | Bridge::Quoted(_)))
    }
}

/// Token base units worth `usd` whole USD at `token_usd` (USD ×10^18 per whole token). Rounded down;
/// `None` for a zero price or overflow.
pub fn usd_to_amount(usd: u64, token_usd: UsdPrice, decimals: u8) -> Option<U256> {
    if token_usd.is_zero() {
        return None;
    }
    let num = U512::from(usd) * U512::from(one_usd()) * pow10(decimals);
    U256::uint_try_from(num / U512::from(token_usd)).ok()
}

/// USD ×10^18 value of `amount` base units at `token_usd`. Rounded down; saturates on overflow.
pub fn amount_to_usd(amount: U256, decimals: u8, token_usd: UsdPrice) -> UsdPrice {
    let usd = U512::from(amount) * U512::from(token_usd) / pow10(decimals);
    UsdPrice::uint_try_from(usd).unwrap_or(UsdPrice::MAX)
}

/// The same token amount in another decimals (the asset can differ per chain). Rounded down.
pub fn rescale(amount: U256, from_decimals: u8, to_decimals: u8) -> U256 {
    let scaled = U512::from(amount) * pow10(to_decimals) / pow10(from_decimals);
    U256::uint_try_from(scaled).unwrap_or(U256::MAX)
}

/// Average fill price, USD ×10^18 per whole asset: `usd` paid or received for `amount` base units.
pub fn fill_price_usd(usd: UsdPrice, amount: U256, decimals: u8) -> Option<UsdPrice> {
    if amount.is_zero() {
        return None;
    }
    UsdPrice::uint_try_from(U512::from(usd) * pow10(decimals) / U512::from(amount)).ok()
}

/// `(price − reference) / reference` in bp100 (percent × 10^4), signed, truncated toward zero.
pub fn diff_bp100(price: UsdPrice, reference: UsdPrice) -> Option<I256> {
    if reference.is_zero() {
        return None;
    }
    let abs = price.abs_diff(reference) * U256::from(1_000_000u64) / reference;
    Some(if price >= reference {
        signed(abs)
    } else {
        -signed(abs)
    })
}

/// `true` when the quoter stopped at the price limit, i.e. the pool could not absorb the whole input.
pub fn hit_price_limit(sqrt_price_after: U256) -> bool {
    let max = U256::from_str_radix(MAX_SQRT_RATIO, 10).expect("valid constant");
    sqrt_price_after <= U256::from(MIN_SQRT_RATIO + 1) || sqrt_price_after >= max - U256::from(1u8)
}

/// Value one size: both swaps in USD, minus the gas that could be priced.
pub fn value_trade(
    size_usd: u64,
    buy: Swap,
    sell: Swap,
    low: &VenuePrice,
    high: &VenuePrice,
    gas_low_usd: Option<UsdPrice>,
    gas_high_usd: Option<UsdPrice>,
) -> Trade {
    let in_usd = amount_to_usd(buy.amount_in, low.quote_token.decimals, low.quote_usd);
    let out_usd = amount_to_usd(sell.amount_out, high.quote_token.decimals, high.quote_usd);
    let costs = gas_low_usd.into_iter().chain(gas_high_usd);
    Trade {
        size_usd,
        buy,
        sell,
        bridge: Bridge::NotNeeded,
        in_usd,
        out_usd,
        gas_low_usd,
        gas_high_usd,
        net_usd: net_of(out_usd, in_usd, costs),
        notes: Vec::new(),
    }
}

/// Replace a cross-chain trade's sell leg with the one quoted on what the bridge delivers, and subtract
/// the bridge's extra cost.
pub fn with_bridge(trade: Trade, quote: BridgeQuote, sell: Swap, high: &VenuePrice) -> Trade {
    let out_usd = amount_to_usd(sell.amount_out, high.quote_token.decimals, high.quote_usd);
    let costs = [trade.gas_low_usd, trade.gas_high_usd, Some(quote.extra_usd)];
    Trade {
        sell,
        out_usd,
        net_usd: net_of(out_usd, trade.in_usd, costs.into_iter().flatten()),
        bridge: Bridge::Quoted(quote),
        ..trade
    }
}

/// Highest `net_usd`; on a tie the smaller size (listed first) wins.
pub fn pick_best(trades: Vec<Trade>) -> Option<Trade> {
    trades
        .into_iter()
        .reduce(|best, t| if t.net_usd > best.net_usd { t } else { best })
}

fn net_of(out_usd: UsdPrice, in_usd: UsdPrice, costs: impl IntoIterator<Item = UsdPrice>) -> I256 {
    costs
        .into_iter()
        .fold(signed(out_usd) - signed(in_usd), |n, c| n - signed(c))
}

fn signed(value: U256) -> I256 {
    I256::try_from(value).unwrap_or(I256::MAX)
}

fn pow10(n: u8) -> U512 {
    U512::from(10u8).pow(U512::from(n))
}

/// Shared by every estimate of one scan cycle: the cycle's config, gas per chain read at most once
/// (FR-405), the LI.FI client and the concurrency limit (FR-407).
pub struct Context {
    pub config: ScanConfig,
    pub lifi: Lifi,
    /// specs/006: exchange data, when `[cex]` is on.
    pub cex: Option<std::sync::Arc<Cex>>,
    gas: BTreeMap<String, OnceCell<Result<GasContext, String>>>,
    permits: Semaphore,
}

impl Context {
    pub fn new(config: ScanConfig, lifi: Lifi) -> Self {
        let gas = config
            .chains
            .keys()
            .map(|k| (k.clone(), OnceCell::new()))
            .collect();
        Self {
            config,
            lifi,
            cex: None,
            gas,
            permits: Semaphore::new(MAX_CONCURRENT_ESTIMATES),
        }
    }

    pub fn with_cex(self, cex: Option<std::sync::Arc<Cex>>) -> Self {
        Self { cex, ..self }
    }

    async fn gas(&self, key: &str) -> Result<GasContext, String> {
        let chain = &self.config.chains[key];
        self.gas[key]
            .get_or_init(|| async {
                fees::gas_context(chain)
                    .await
                    .map_err(|e| short_error(&format!("{e:#}"), chain))
            })
            .await
            .clone()
    }
}

/// Estimate executing `d`; `native_usd` maps chain key → wrapped-native USD price of this cycle.
pub async fn estimate(
    ctx: &Context,
    d: &Deviation,
    native_usd: &BTreeMap<String, UsdPrice>,
) -> Estimate {
    let sizes = &ctx.config.settings.trade_sizes_usd;
    let range = (sizes[0], sizes[sizes.len() - 1]);
    let _permit = ctx
        .permits
        .acquire()
        .await
        .expect("semaphore is never closed");
    let result = best_trade(ctx, d, native_usd).await;
    let cex_route = match &result {
        Ok(t) => cex_route(ctx, d, t, native_usd).await,
        Err(_) => None,
    };
    let route_ok = matches!(&cex_route, Some(Ok(r)) if r.net_usd > I256::ZERO);
    let blocked = match &result {
        Ok(t) => token_problem(&ctx.config, d, t, route_ok).await,
        Err(_) => None,
    };
    Estimate {
        sizes: range,
        result,
        blocked,
        cex: cex_markets(ctx, d),
        cex_route,
    }
}

/// specs/006 D6: estimate a DEX↔CEX candidate at every size; the order book is read once.
pub async fn estimate_dex_cex(
    ctx: &Context,
    c: &CexDeviation,
    native_usd: &BTreeMap<String, UsdPrice>,
) -> CexEstimate {
    let sizes = &ctx.config.settings.trade_sizes_usd;
    let range = (sizes[0], sizes[sizes.len() - 1]);
    let _permit = ctx
        .permits
        .acquire()
        .await
        .expect("semaphore is never closed");
    let result = best_cex_trade(ctx, c, native_usd).await;
    let blocked = match &result {
        Ok(t) if t.net_usd > I256::ZERO => {
            let v = &c.dex;
            let chain = &ctx.config.chains[&v.chain_key];
            let amount = if c.dex_cheap {
                t.swap.amount_out
            } else {
                t.swap.amount_in
            };
            match crate::probe::probe(chain, v.pool, v.asset_token.address, amount).await {
                Ok(p) => p
                    .verdict()
                    .err()
                    .map(|why| format!("{} trên {}: {why}", v.asset_token.symbol, chain.name)),
                Err(e) => {
                    eprintln!(
                        "probe {}: {}",
                        chain.name,
                        short_error(&format!("{e:#}"), chain)
                    );
                    None
                }
            }
        }
        _ => None,
    };
    CexEstimate {
        sizes: range,
        result,
        blocked,
    }
}

async fn best_cex_trade(
    ctx: &Context,
    c: &CexDeviation,
    native_usd: &BTreeMap<String, UsdPrice>,
) -> Result<CexTrade, String> {
    let cex = ctx.cex.as_ref().ok_or("chưa bật [cex]")?;
    let v = &c.dex;
    let (chain, quoter) = side(&ctx.config, v)?;
    let rpc = provider(chain)?;
    let settings = &ctx.config.settings;
    let m = &c.market;
    let ex = m.exchange();
    let book = cex
        .client
        .book(ex, &m.ticker.coin, &m.ticker.quote)
        .await
        .map_err(|e| crate::format::first_line(&format!("{e:#}"), 120))?;
    let unit = m
        .net
        .multiplier
        .checked_mul(U256::from(10u8).pow(U256::from(v.asset_token.decimals)))
        .ok_or("tràn số")?;
    let taker = ctx.config.cex.taker_fee_bps;
    let mut notes = Vec::new();
    let gas = ctx.gas(&v.chain_key).await;
    let native = native_usd.get(&v.chain_key).copied();
    let deposit_gas = match (&gas, native) {
        (Ok(g), Some(n)) => fees::tx_gas_usd(DEPOSIT_GAS, g, n, chain.wrapped_native.decimals),
        _ => None,
    };
    let mut trades = Vec::new();
    if c.dex_cheap {
        let amounts: Vec<U256> = settings
            .trade_sizes_usd
            .iter()
            .map(|&s| usd_to_amount(s, v.quote_usd, v.quote_token.decimals))
            .collect::<Option<_>>()
            .ok_or("giá token báo giá bằng 0")?;
        let buys = quote(&rpc, quoter, v, true, &amounts, settings)
            .await
            .map_err(|e| format!("quote {}: {}", v.chain_name, short_error(&e, chain)))?;
        for (&size, buy) in settings.trade_sizes_usd.iter().zip(buys) {
            let Some(buy) = buy else { continue };
            let swap_gas = gas_usd(&gas, native, chain, buy.pool_gas, &mut notes);
            let total_gas = swap_gas.zip(deposit_gas).map(|(a, b)| a + b);
            if let Some(t) = value_dex_to_cex(size, buy, v, &book.bids, unit, taker, total_gas) {
                trades.push(t);
            }
        }
    } else {
        let mut bought = Vec::new();
        for &size in &settings.trade_sizes_usd {
            let spend = crate::cex::book::after_fee(U256::from(size) * one_usd(), taker);
            let Some(units) = crate::cex::book::buy_from(&book.asks, spend, unit) else {
                continue;
            };
            let fee_units = match &m.net.fee {
                Some(fee) => {
                    match after_withdraw(units, fee, m.net.multiplier, v.asset_token.decimals) {
                        Some(left) => Some(units - left),
                        None => continue,
                    }
                }
                None => None,
            };
            bought.push((size, units, fee_units));
        }
        if m.net.fee.is_none() {
            notes.push(format!("phí rút {} chưa rõ", ex.name()));
        }
        let arrivals: Vec<U256> = bought
            .iter()
            .map(|(_, u, f)| *u - f.unwrap_or_default())
            .collect();
        let sells = quote(&rpc, quoter, v, false, &arrivals, settings)
            .await
            .map_err(|e| format!("quote {}: {}", v.chain_name, short_error(&e, chain)))?;
        for ((size, units, fee_units), sell) in bought.into_iter().zip(sells) {
            let Some(sell) = sell else { continue };
            let swap_gas = gas_usd(&gas, native, chain, sell.pool_gas, &mut notes);
            trades.push(value_cex_to_dex(size, units, fee_units, sell, v, swap_gas));
        }
    }
    let mut best = trades
        .into_iter()
        .reduce(|best, t| if t.net_usd > best.net_usd { t } else { best })
        .ok_or_else(|| {
            "sổ lệnh hoặc pool không nhận được cỡ lệnh nào (thiếu thanh khoản)".to_string()
        })?;
    if c.dex_cheap && deposit_gas.is_none() {
        notes.push(format!("gas nạp trên {}", chain.name));
    }
    best.notes = notes;
    Ok(best)
}

/// The asset's markets on the exchanges, matched on the low or the high chain, one per exchange.
fn cex_markets(ctx: &Context, d: &Deviation) -> Vec<Market> {
    let Some(cex) = &ctx.cex else {
        return Vec::new();
    };
    let min = ctx.config.cex.min_volume_usd;
    let mut out: Vec<Market> = Vec::new();
    for v in [&d.low, &d.high] {
        for m in cex.markets(&v.chain_key, v.asset_token.address, min) {
            if out.iter().all(|o| o.exchange() != m.exchange()) {
                out.push(m);
            }
        }
    }
    out.sort_by_key(|m| m.exchange());
    out
}

/// specs/006 D7: through each exchange that takes deposits of the asset on the low chain and pays it
/// out on the high chain, sell what arrives; the best net wins. Only for cross-chain trades that do not
/// already lose before the bridge.
async fn cex_route(
    ctx: &Context,
    d: &Deviation,
    t: &Trade,
    native_usd: &BTreeMap<String, UsdPrice>,
) -> Option<Result<CexRoute, String>> {
    let cex = ctx.cex.as_ref()?;
    if d.kind != DeviationKind::CrossChain || matches!(t.bridge, Bridge::NotAsked) {
        return None;
    }
    let (low, high) = (&d.low, &d.high);
    let pairs: Vec<(Network, Network)> = cex
        .networks(&low.chain_key, low.asset_token.address)
        .into_iter()
        .filter_map(|n| {
            let out = cex.network(n.exchange, &n.coin, &high.chain_key)?;
            (out.address == high.asset_token.address).then_some((n, out))
        })
        .collect();
    if pairs.is_empty() {
        return None;
    }
    let open: Vec<_> = pairs
        .iter()
        .filter(|(i, o)| i.deposit && o.withdraw)
        .collect();
    if open.is_empty() {
        return Some(Err(format!(
            "không sàn nào đang mở nạp trên {} và rút trên {}",
            low.chain_name, high.chain_name
        )));
    }
    let (high_chain, high_quoter) = side(&ctx.config, high).ok()?;
    let high_rpc = provider(high_chain).ok()?;
    let low_chain = &ctx.config.chains[&low.chain_key];
    let deposit_gas = match (
        ctx.gas(&low.chain_key).await,
        native_usd.get(&low.chain_key),
    ) {
        (Ok(g), Some(&native)) => {
            fees::tx_gas_usd(DEPOSIT_GAS, &g, native, low_chain.wrapped_native.decimals)
        }
        _ => None,
    };
    let bought = rescale(
        t.buy.amount_out,
        low.asset_token.decimals,
        high.asset_token.decimals,
    );
    let mut best: Option<CexRoute> = None;
    let mut why = String::new();
    for (into, out) in open {
        let fee_units = match &out.fee {
            Some(fee) => {
                match after_withdraw(bought, fee, out.multiplier, high.asset_token.decimals) {
                    Some(left) => Some(bought - left),
                    None => {
                        why = format!("phí rút của {} lớn hơn lượng mua", out.exchange.name());
                        continue;
                    }
                }
            }
            None => None,
        };
        let arrives = bought - fee_units.unwrap_or_default();
        match quote_one(
            &high_rpc,
            high_quoter,
            high,
            false,
            arrives,
            &ctx.config.settings,
        )
        .await
        {
            Ok(Some(sell)) => {
                let mut r = value_route(t, out, fee_units, deposit_gas, sell, high);
                r.confirms = into.confirms;
                if best.as_ref().is_none_or(|b| r.net_usd > b.net_usd) {
                    best = Some(r);
                }
            }
            Ok(None) => why = format!("pool bán không nhận được {}", high.asset_token.symbol),
            Err(e) => why = format!("quote sau khi rút: {}", short_error(&e, high_chain)),
        }
    }
    Some(best.ok_or(why))
}

/// Why a profitable-looking trade must not be made (specs/005 D6, run at estimate time so the alert says
/// so): LI.FI refuses the token, or the transfer probe sees a tax or a blocked transfer on either pool.
/// A probe that cannot run (RPC error) blocks nothing here; execution probes again and stops on errors.
/// Since specs/006 a LI.FI refusal alone does not block when a CEX route pays (`route_ok`): the probe
/// decides, since a taxed token also loses on the deposit.
async fn token_problem(
    config: &ScanConfig,
    d: &Deviation,
    t: &Trade,
    route_ok: bool,
) -> Option<String> {
    if let Bridge::Failed(e) = &t.bridge
        && lifi_denied(e)
        && !route_ok
    {
        return Some(format!(
            "LI.FI từ chối bridge token này (thường do thuế chuyển hoặc token bị cấm): {e}"
        ));
    }
    if t.net_usd <= I256::ZERO {
        return None;
    }
    let probe = async |v: &VenuePrice, amount: U256| {
        let chain = &config.chains[&v.chain_key];
        let r = crate::probe::probe(chain, v.pool, v.asset_token.address, amount).await;
        (chain, r)
    };
    let (low, high) = tokio::join!(
        probe(&d.low, t.buy.amount_out),
        probe(&d.high, t.sell.amount_in)
    );
    for (v, (chain, r)) in [(&d.low, low), (&d.high, high)] {
        match r.map(|p| p.verdict()) {
            Ok(Ok(())) => {}
            Ok(Err(why)) => {
                return Some(format!(
                    "{} trên {}: {why}",
                    v.asset_token.symbol, chain.name
                ));
            }
            Err(e) => eprintln!(
                "probe {}: {}",
                chain.name,
                short_error(&format!("{e:#}"), chain)
            ),
        }
    }
    None
}

/// LI.FI's answer for a token it will not bridge ("Token … is invalid or in deny list").
fn lifi_denied(error: &str) -> bool {
    error.contains("deny list") || error.contains("is invalid")
}

async fn best_trade(
    ctx: &Context,
    d: &Deviation,
    native_usd: &BTreeMap<String, UsdPrice>,
) -> Result<Trade, String> {
    let (low, high) = (&d.low, &d.high);
    let (low_chain, low_quoter) = side(&ctx.config, low)?;
    let (high_chain, high_quoter) = side(&ctx.config, high)?;
    let low_rpc = provider(low_chain)?;
    let high_rpc = provider(high_chain)?;
    let settings = &ctx.config.settings;

    // Buy leg for every size, then the sell leg for what each buy returns (pre-bridge when cross-chain).
    let amounts: Vec<U256> = settings
        .trade_sizes_usd
        .iter()
        .map(|&size| usd_to_amount(size, low.quote_usd, low.quote_token.decimals))
        .collect::<Option<_>>()
        .ok_or("giá token báo giá bằng 0")?;
    let buys = quote(&low_rpc, low_quoter, low, true, &amounts, settings)
        .await
        .map_err(|e| format!("quote {}: {}", low.chain_name, short_error(&e, low_chain)))?;
    let sell_inputs: Vec<U256> = buys
        .iter()
        .map(|b| {
            b.map_or(U256::ZERO, |b| {
                rescale(
                    b.amount_out,
                    low.asset_token.decimals,
                    high.asset_token.decimals,
                )
            })
        })
        .collect();
    let sells = quote(&high_rpc, high_quoter, high, false, &sell_inputs, settings)
        .await
        .map_err(|e| format!("quote {}: {}", high.chain_name, short_error(&e, high_chain)))?;

    let (gas_low, gas_high) = tokio::join!(ctx.gas(&low.chain_key), ctx.gas(&high.chain_key));
    let mut notes = Vec::new();
    let mut trades = Vec::new();
    for ((&size, buy), sell) in settings.trade_sizes_usd.iter().zip(&buys).zip(&sells) {
        let (Some(buy), Some(sell)) = (buy, sell) else {
            continue;
        };
        let native = |v: &VenuePrice| native_usd.get(&v.chain_key).copied();
        let g_low = gas_usd(&gas_low, native(low), low_chain, buy.pool_gas, &mut notes);
        let g_high = gas_usd(
            &gas_high,
            native(high),
            high_chain,
            sell.pool_gas,
            &mut notes,
        );
        trades.push(value_trade(size, *buy, *sell, low, high, g_low, g_high));
    }
    let mut best = pick_best(trades).ok_or_else(|| {
        format!(
            "không pool nào nhận được lệnh {} – {} USD (thiếu thanh khoản)",
            settings.trade_sizes_usd[0],
            settings.trade_sizes_usd[settings.trade_sizes_usd.len() - 1]
        )
    })?;
    best.notes = notes;

    if d.kind == DeviationKind::CrossChain {
        best = if best.net_usd <= I256::ZERO {
            Trade {
                bridge: Bridge::NotAsked,
                ..best
            }
        } else {
            bridge_and_resell(
                ctx,
                best,
                low,
                high,
                low_chain,
                high_chain,
                &high_rpc,
                high_quoter,
            )
            .await
        };
    }
    Ok(best)
}

/// The venue's chain and QuoterV2, or why it cannot be quoted.
fn side<'a>(config: &'a ScanConfig, v: &VenuePrice) -> Result<(&'a ScanChain, Address), String> {
    let quoter = config.venues[v.venue].quoter.ok_or_else(|| {
        format!(
            "{} trên {} chưa có quoter trong config",
            v.dex, v.chain_name
        )
    })?;
    Ok((&config.chains[&v.chain_key], quoter))
}

/// USD gas of one swap on `chain`, or `None` with the reason added once to `notes`.
fn gas_usd(
    gas: &Result<GasContext, String>,
    native_usd: Option<UsdPrice>,
    chain: &ScanChain,
    pool_gas: u64,
    notes: &mut Vec<String>,
) -> Option<UsdPrice> {
    let priced = match (gas, native_usd) {
        (Ok(g), Some(native)) => {
            fees::swap_gas_usd(pool_gas, g, native, chain.wrapped_native.decimals)
                .ok_or_else(|| "tràn số".to_string())
        }
        (Err(e), _) => Err(e.clone()),
        (_, None) => Err(format!("chưa có giá {}", chain.wrapped_native.symbol)),
    };
    priced
        .map_err(|e| {
            let note = format!("gas {}: {e}", chain.name);
            if !notes.contains(&note) {
                notes.push(note);
            }
        })
        .ok()
}

/// Quote the bridge for the asset bought, then sell what arrives; on failure keep the pre-bridge numbers.
#[allow(clippy::too_many_arguments)]
async fn bridge_and_resell(
    ctx: &Context,
    trade: Trade,
    low: &VenuePrice,
    high: &VenuePrice,
    low_chain: &ScanChain,
    high_chain: &ScanChain,
    high_rpc: &DynProvider,
    high_quoter: Address,
) -> Trade {
    let bridged = ctx
        .lifi
        .quote(
            (low_chain.chain_id, low.asset_token.address),
            (high_chain.chain_id, high.asset_token.address),
            trade.buy.amount_out,
        )
        .await;
    let quote = match bridged {
        Ok(q) => q,
        Err(e) => {
            return Trade {
                bridge: Bridge::Failed(crate::format::first_line(&format!("{e:#}"), 120)),
                ..trade
            };
        }
    };
    let settings = &ctx.config.settings;
    match quote_one(
        high_rpc,
        high_quoter,
        high,
        false,
        quote.to_amount,
        settings,
    )
    .await
    {
        Ok(Some(sell)) => with_bridge(trade, quote, sell, high),
        Ok(None) => Trade {
            bridge: Bridge::Failed(format!(
                "pool bán không nhận được {} sau cầu",
                high.asset_token.symbol
            )),
            ..trade
        },
        Err(e) => Trade {
            bridge: Bridge::Failed(format!("quote sau cầu: {}", short_error(&e, high_chain))),
            ..trade
        },
    }
}

fn provider(chain: &ScanChain) -> Result<DynProvider, String> {
    let url = chain
        .rpc_url
        .parse()
        .map_err(|_| format!("{}: rpc_url không hợp lệ", chain.name))?;
    Ok(ProviderBuilder::new().connect_http(url).erased())
}

/// Quote `amounts` on `v`'s pool through its QuoterV2, all in one Multicall3 batch at the latest block.
/// `buy`: quote token → asset; else asset → quote token. A zero amount, a reverted call or a quote that
/// hit the price limit gives `None`.
async fn quote(
    rpc: &DynProvider,
    quoter: Address,
    v: &VenuePrice,
    buy: bool,
    amounts: &[U256],
    settings: &crate::scan::config::ScanSettings,
) -> Result<Vec<Option<Swap>>, String> {
    let (token_in, token_out) = if buy {
        (v.quote_token.address, v.asset_token.address)
    } else {
        (v.asset_token.address, v.quote_token.address)
    };
    let calls = amounts
        .iter()
        .map(|&amount_in| {
            let call = IQuoterV2::quoteExactInputSingleCall {
                params: IQuoterV2::QuoteExactInputSingleParams {
                    tokenIn: token_in,
                    tokenOut: token_out,
                    amountIn: amount_in,
                    fee: U24::from(v.fee),
                    sqrtPriceLimitX96: Default::default(),
                },
            };
            (quoter, call.abi_encode().into())
        })
        .collect();
    let run = async {
        let block = rpc.get_block_number().await.context("eth_blockNumber")?;
        crate::scan::fetch::multicall::<IQuoterV2::quoteExactInputSingleCall>(
            rpc,
            calls,
            Some(block),
            settings,
        )
        .await
    };
    let results: Result<_> = run.await;
    let results = results.map_err(|e| format!("{e:#}"))?;
    Ok(amounts
        .iter()
        .zip(results)
        .map(|(&amount_in, r)| {
            let r = r?;
            let out_ok = !amount_in.is_zero()
                && !r.amountOut.is_zero()
                && !hit_price_limit(U256::from(r.sqrtPriceX96After));
            out_ok.then(|| Swap {
                amount_in,
                amount_out: r.amountOut,
                pool_gas: u64::try_from(r.gasEstimate).unwrap_or(u64::MAX),
            })
        })
        .collect())
}

async fn quote_one(
    rpc: &DynProvider,
    quoter: Address,
    v: &VenuePrice,
    buy: bool,
    amount: U256,
    settings: &crate::scan::config::ScanSettings,
) -> Result<Option<Swap>, String> {
    Ok(quote(rpc, quoter, v, buy, &[amount], settings)
        .await?
        .pop()
        .flatten())
}

/// Quote one swap on `v`'s pool through the venue's QuoterV2 at the latest block (specs/005 re-quotes
/// each leg right before sending it). `None`: the pool cannot take `amount`.
pub(crate) async fn quote_swap(
    config: &ScanConfig,
    v: &VenuePrice,
    buy: bool,
    amount: U256,
) -> Result<Option<Swap>, String> {
    let (chain, quoter) = side(config, v)?;
    let rpc = provider(chain)?;
    quote_one(&rpc, quoter, v, buy, amount, &config.settings)
        .await
        .map_err(|e| short_error(&e, chain))
}

/// First line of an error, RPC URL (may hold an API key) replaced by `<rpc_url>`.
fn short_error(text: &str, chain: &ScanChain) -> String {
    crate::format::first_line(&crate::scan::redact_url(text, &chain.rpc_url), 120)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::valuation::test_token;

    fn usd(whole: u64) -> UsdPrice {
        U256::from(whole) * one_usd()
    }

    fn e(n: u8) -> U256 {
        U256::from(10u8).pow(U256::from(n))
    }

    #[test]
    fn usd_amount_conversions_round_down() {
        // 1,000 USD of a 6-decimal stable at 1 USD = 1,000 × 10^6.
        assert_eq!(
            usd_to_amount(1_000, usd(1), 6),
            Some(U256::from(1_000u64) * e(6))
        );
        // 100 USD of WETH at 3,000 USD = 0.0333… WETH, floored at 18 decimals.
        assert_eq!(
            usd_to_amount(100, usd(3_000), 18),
            Some(U256::from(33_333_333_333_333_333u64))
        );
        assert_eq!(usd_to_amount(100, U256::ZERO, 18), None);
        // 0.5 WETH × 3,000 USD = 1,500 USD; 1 base unit of a 6-decimal token at 1 USD = 10^12 (×10^18 USD).
        assert_eq!(
            amount_to_usd(e(18) / U256::from(2u8), 18, usd(3_000)),
            usd(1_500)
        );
        assert_eq!(amount_to_usd(U256::from(1u8), 6, usd(1)), e(12));
        // 7 base units of a 37-decimal token at 1 USD = 7 × 10^-19 USD → floored to 0 (×10^18 units).
        assert_eq!(amount_to_usd(U256::from(7u8), 37, usd(1)), U256::ZERO);
    }

    #[test]
    fn rescale_between_decimals_rounds_down() {
        assert_eq!(
            rescale(U256::from(1_234_567u64), 6, 18),
            U256::from(1_234_567u64) * e(12)
        );
        assert_eq!(
            rescale(U256::from(1_999_999_999_999u64), 18, 6),
            U256::from(1u8)
        );
        assert_eq!(rescale(U256::from(42u8), 8, 8), U256::from(42u8));
    }

    #[test]
    fn fill_price_and_diff() {
        // 2,500 USD for 412.5 UNI → 6.0606… USD per UNI.
        let fill = fill_price_usd(usd(2_500), U256::from(4_125u64) * e(17), 18).unwrap();
        assert_eq!(fill, U256::from(6_060_606_060_606_060_606u64));
        assert_eq!(fill_price_usd(usd(1), U256::ZERO, 18), None);
        // 6.06 vs 6.00 → +1.00 %; 5.94 vs 6.00 → −1.00 %, truncated toward zero.
        let p = |cents: u64| U256::from(cents) * e(16);
        assert_eq!(
            diff_bp100(p(606), p(600)),
            Some(I256::try_from(10_000).unwrap())
        );
        assert_eq!(
            diff_bp100(p(594), p(600)),
            Some(I256::try_from(-10_000).unwrap())
        );
        assert_eq!(diff_bp100(p(1), U256::ZERO), None);
    }

    #[test]
    fn price_limit_means_partial_fill() {
        assert!(hit_price_limit(U256::from(MIN_SQRT_RATIO + 1)));
        let max = U256::from_str_radix(MAX_SQRT_RATIO, 10).unwrap();
        assert!(hit_price_limit(max - U256::from(1u8)));
        assert!(!hit_price_limit(U256::from(1u8) << 96));
    }

    fn side(chain: &str, quote: &str, quote_decimals: u8, quote_usd: UsdPrice) -> VenuePrice {
        VenuePrice {
            asset: 0,
            asset_label: "UNI".into(),
            venue: 0,
            chain_key: chain.into(),
            chain_name: chain.into(),
            dex: "Uniswap v3".into(),
            fee: 3000,
            pair: format!("UNI/{quote}"),
            pool: Address::ZERO,
            price_usd: usd(6),
            tvl_usd: usd(1_000_000),
            block: 1,
            asset_token: test_token("UNI", 18),
            quote_token: test_token(quote, quote_decimals),
            quote_usd,
        }
    }

    fn swap(amount_in: U256, amount_out: U256) -> Swap {
        Swap {
            amount_in,
            amount_out,
            pool_gas: 100_000,
        }
    }

    fn signed_usd(cents: i64) -> I256 {
        I256::try_from(cents).unwrap() * I256::try_from(10i64.pow(16)).unwrap()
    }

    #[test]
    fn value_trade_nets_out_gas_and_mixed_quote_tokens() {
        // Buy 1,000 USDC → 165 UNI; sell 165 UNI → 0.34 WETH at 3,000 USD = 1,020 USD; gas 3 + 2 USD.
        let low = side("base", "USDC", 6, usd(1));
        let high = side("ethereum", "WETH", 18, usd(3_000));
        let buy = swap(U256::from(1_000u64) * e(6), U256::from(165u64) * e(18));
        let sell = swap(U256::from(165u64) * e(18), U256::from(34u64) * e(16));
        let t = value_trade(1_000, buy, sell, &low, &high, Some(usd(3)), Some(usd(2)));
        assert_eq!(t.in_usd, usd(1_000));
        assert_eq!(t.out_usd, usd(1_020));
        assert_eq!(t.net_usd, signed_usd(1_500));
        // Unknown gas is left out of the net (and named in notes by the caller).
        let t = value_trade(1_000, buy, sell, &low, &high, None, Some(usd(2)));
        assert_eq!(t.net_usd, signed_usd(1_800));
        // A loss is negative.
        let sell = swap(U256::from(165u64) * e(18), U256::from(33u64) * e(16));
        let t = value_trade(1_000, buy, sell, &low, &high, Some(usd(3)), Some(usd(2)));
        assert_eq!(t.net_usd, signed_usd(-1_500));
    }

    #[test]
    fn estimate_is_profitable_only_when_trade_result_is_positive() {
        let low = side("base", "USDC", 6, usd(1));
        let high = side("ethereum", "WETH", 18, usd(3_000));
        let buy = swap(U256::from(1_000u64) * e(6), U256::from(165u64) * e(18));
        let sell = swap(U256::from(165u64) * e(18), U256::from(34u64) * e(16));
        let profit = value_trade(1_000, buy, sell, &low, &high, Some(usd(3)), Some(usd(2)));
        assert!(profit.net_usd > I256::ZERO);
        let est = Estimate {
            sizes: (1_000, 1_000),
            result: Ok(profit),
            blocked: None,
            cex: vec![],
            cex_route: None,
        };
        assert!(est.is_profitable());

        let sell = swap(U256::from(165u64) * e(18), U256::from(33u64) * e(16));
        let loss = value_trade(1_000, buy, sell, &low, &high, Some(usd(3)), Some(usd(2)));
        assert!(loss.net_usd < I256::ZERO);
        let est = Estimate {
            sizes: (1_000, 1_000),
            result: Ok(loss),
            blocked: None,
            cex: vec![],
            cex_route: None,
        };
        assert!(!est.is_profitable());

        let est = Estimate {
            sizes: (1_000, 1_000),
            result: Err("no quote".into()),
            blocked: None,
            cex: vec![],
            cex_route: None,
        };
        assert!(!est.is_profitable());
    }

    #[test]
    fn blocked_estimate_is_neither_profitable_nor_complete() {
        let low = side("base", "USDC", 6, usd(1));
        let high = side("ethereum", "WETH", 18, usd(3_000));
        let buy = swap(U256::from(1_000u64) * e(6), U256::from(165u64) * e(18));
        let sell = swap(U256::from(165u64) * e(18), U256::from(34u64) * e(16));
        let profit = value_trade(1_000, buy, sell, &low, &high, Some(usd(3)), Some(usd(2)));
        let est = Estimate {
            sizes: (1_000, 1_000),
            result: Ok(profit),
            blocked: Some("thuế chuyển".into()),
            cex: vec![],
            cex_route: None,
        };
        assert!(!est.is_profitable());
        assert!(!est.is_complete());
    }

    #[test]
    fn withdrawal_fee_comes_off_the_amount() {
        use crate::cex::book::Dec;
        let fee = |fixed: &str, rate: &str| WithdrawFee {
            fixed: Dec::parse(fixed).unwrap(),
            rate: Dec::parse(rate).unwrap(),
        };
        // 1,000 tokens (9 decimals), fee 1 coin of 10^6 tokens is more than the amount.
        assert_eq!(
            after_withdraw(
                U256::from(1_000u64) * e(9),
                &fee("1", "0"),
                U256::from(1_000_000u64),
                9
            ),
            None
        );
        // 10 tokens (18 decimals), fee 0.5 coin + 1 % → 10 − 0.5 − 0.1 = 9.4.
        assert_eq!(
            after_withdraw(
                U256::from(10u8) * e(18),
                &fee("0.5", "0.01"),
                U256::from(1u8),
                18
            ),
            Some(U256::from(94u8) * e(17))
        );
        // Rounding up: a fee of 1 wei-fraction still costs 1 unit.
        assert_eq!(
            after_withdraw(
                U256::from(10u8),
                &fee("0.0000000000000000001", "0"),
                U256::from(1u8),
                18
            ),
            Some(U256::from(9u8))
        );
    }

    #[test]
    fn route_is_valued_like_a_trade_and_counts_as_profitable() {
        let low = side("bnb", "WBNB", 18, usd(600));
        let high = side("ethereum", "WETH", 18, usd(3_000));
        let buy = swap(e(18), U256::from(1_000u64) * e(18));
        let pre_bridge_sell = swap(U256::from(1_000u64) * e(18), U256::from(3u8) * e(17));
        let trade = Trade {
            bridge: Bridge::Failed(
                "li.quest: HTTP 400: Token … is invalid or in deny list.".into(),
            ),
            ..value_trade(
                600,
                buy,
                pre_bridge_sell,
                &low,
                &high,
                Some(usd(1)),
                Some(usd(2)),
            )
        };
        let net = Network {
            exchange: Exchange::Kucoin,
            coin: "X".into(),
            chain_key: "ethereum".into(),
            address: Address::ZERO,
            deposit: true,
            withdraw: true,
            fee: None,
            confirms: None,
            multiplier: U256::from(1u8),
        };
        // 990 arrive (10 fee) and sell for 0.25 WETH = 750 USD; 750 − 600 − 1 − 2 − 0.5 = 146.5.
        let sell = swap(U256::from(990u64) * e(18), U256::from(25u8) * e(16));
        let r = value_route(
            &trade,
            &net,
            Some(U256::from(10u8) * e(18)),
            Some(usd(1) / U256::from(2u8)),
            sell,
            &high,
        );
        assert_eq!(r.out_usd, usd(750));
        assert_eq!(
            r.net_usd,
            I256::try_from(usd(146) + usd(1) / U256::from(2u8)).unwrap()
        );
        let mut est = Estimate {
            sizes: (600, 600),
            result: Ok(Trade {
                net_usd: I256::try_from(-1).unwrap(),
                ..trade
            }),
            blocked: None,
            cex: vec![],
            cex_route: Some(Ok(r)),
        };
        assert!(est.is_profitable(), "the route pays");
        assert!(!est.is_complete(), "execution never uses the route");
        est.blocked = Some("thuế".into());
        assert!(!est.is_profitable());
    }

    #[test]
    fn dex_cex_trades_in_both_directions() {
        use crate::cex::book::Dec;
        let d = |s: &str| Dec::parse(s).unwrap();
        let v = side("base", "USDC", 6, usd(1));
        let unit = e(18);
        // DEX cheaper: 1,000 USDC → 172 UNI; bids 6.00 × 100, 5.90 × 100 → 600 + 424.8 = 1,024.8; fee 0.1 %.
        let buy = swap(U256::from(1_000u64) * e(6), U256::from(172u64) * e(18));
        let bids = vec![(d("6.00"), d("100")), (d("5.90"), d("100"))];
        let t = value_dex_to_cex(1_000, buy, &v, &bids, unit, 10, Some(usd(1))).unwrap();
        assert_eq!(t.in_usd, usd(1_000));
        // 1,024.8 × 0.999 = 1,023.7752.
        assert_eq!(t.out_usd, U256::from(10_237_752u64) * e(14));
        assert_eq!(
            t.net_usd,
            I256::try_from(U256::from(227_752u64) * e(14)).unwrap()
        );
        assert_eq!(
            value_dex_to_cex(1_000, buy, &v, &bids[..1].to_vec(), unit, 10, None),
            None,
            "book too thin"
        );

        // Exchange cheaper: 170 UNI bought, 1 UNI fee, 169 sold for 1,030 USDC; gas 2 → net 28.
        let sell = swap(U256::from(169u64) * e(18), U256::from(1_030u64) * e(6));
        let t = value_cex_to_dex(
            1_000,
            U256::from(170u64) * e(18),
            Some(e(18)),
            sell,
            &v,
            Some(usd(2)),
        );
        assert_eq!(t.net_usd, I256::try_from(usd(28)).unwrap());
        let est = CexEstimate {
            sizes: (10, 1_000),
            result: Ok(t),
            blocked: None,
        };
        assert!(est.is_profitable());
        assert!(
            !CexEstimate {
                blocked: Some("x".into()),
                ..est
            }
            .is_profitable()
        );
    }

    #[test]
    fn lifi_refusing_the_token_is_recognised() {
        assert!(lifi_denied(
            "li.quest: HTTP 400 Bad Request: Token 56-0xc748673057861a797275cd8a068abb95a902e8de is invalid or in deny list."
        ));
        assert!(!lifi_denied("li.quest: HTTP 429 Too Many Requests"));
        assert!(!lifi_denied("li.quest: no route"));
    }

    #[test]
    fn estimate_is_complete_only_without_unpriced_costs() {
        let low = side("base", "USDC", 6, usd(1));
        let high = side("ethereum", "WETH", 18, usd(3_000));
        let buy = swap(U256::from(1_000u64) * e(6), U256::from(165u64) * e(18));
        let sell = swap(U256::from(165u64) * e(18), U256::from(34u64) * e(16));
        let trade = value_trade(1_000, buy, sell, &low, &high, Some(usd(3)), Some(usd(2)));
        let est = |t: Trade| Estimate {
            sizes: (1_000, 1_000),
            result: Ok(t),
            blocked: None,
            cex: vec![],
            cex_route: None,
        };
        assert!(est(trade.clone()).is_complete());
        let quote = BridgeQuote {
            to_amount: U256::from(165u64) * e(18),
            extra_usd: usd(1),
            tool: "x".into(),
            duration_secs: 60,
        };
        let bridged = with_bridge(trade.clone(), quote, sell, &high);
        assert!(est(bridged).is_complete());
        for bridge in [Bridge::NotAsked, Bridge::Failed("no route".into())] {
            let t = Trade {
                bridge,
                ..trade.clone()
            };
            assert!(!est(t).is_complete());
        }
        let mut t = trade;
        t.notes.push("gas base: x".into());
        assert!(!est(t).is_complete());
        let err = Estimate {
            sizes: (1_000, 1_000),
            result: Err("no quote".into()),
            blocked: None,
            cex: vec![],
            cex_route: None,
        };
        assert!(!err.is_complete());
    }

    #[test]
    fn bridge_replaces_sell_and_subtracts_extra_cost() {
        let low = side("base", "USDC", 6, usd(1));
        let high = side("ethereum", "USDC", 6, usd(1));
        let buy = swap(U256::from(1_000u64) * e(6), U256::from(165u64) * e(18));
        let pre = swap(U256::from(165u64) * e(18), U256::from(1_030u64) * e(6));
        let t = value_trade(1_000, buy, pre, &low, &high, Some(usd(3)), Some(usd(2)));
        let q = BridgeQuote {
            to_amount: U256::from(164u64) * e(18),
            extra_usd: usd(1) / U256::from(2u8),
            tool: "Across".into(),
            duration_secs: 60,
        };
        let after = swap(q.to_amount, U256::from(1_024u64) * e(6));
        let t = with_bridge(t, q.clone(), after, &high);
        assert_eq!(t.out_usd, usd(1_024));
        // 1,024 − 1,000 − 3 − 2 − 0.5 = 18.5
        assert_eq!(t.net_usd, signed_usd(1_850));
        assert_eq!(t.sell, after);
        assert_eq!(t.bridge, Bridge::Quoted(q));
    }

    #[test]
    fn best_trade_is_highest_net_first_on_ties() {
        let low = side("base", "USDC", 6, usd(1));
        let t = |size: u64, out: u64| {
            value_trade(
                size,
                swap(U256::from(size) * e(6), e(18)),
                swap(e(18), U256::from(out) * e(6)),
                &low,
                &low,
                None,
                None,
            )
        };
        let best = pick_best(vec![
            t(100, 101),
            t(1_000, 1_010),
            t(5_000, 5_010),
            t(10_000, 9_000),
        ]);
        assert_eq!(best.unwrap().size_usd, 1_000);
        assert_eq!(pick_best(vec![]), None);
    }
}
