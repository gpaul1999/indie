//! Multichain spread scanner (specs/002-multichain-spread-scanner).

pub mod config;
pub mod deviation;
pub mod fetch;
pub mod report;
pub mod tokens;
pub mod valuation;

use std::collections::{BTreeMap, BTreeSet};

use alloy::providers::{Provider, ProviderBuilder};
use futures::{StreamExt, stream::FuturesUnordered};
use jiff::Timestamp;

use crate::config::Venue;
use crate::price::UsdPrice;
use config::{ScanChain, ScanConfig};
use deviation::Deviation;
use report::{ChainCoverage, ChainStatus, ScanReport};
use tokens::{Asset, TokenList};
use valuation::{PoolState, VenuePrice};

/// Scan every configured chain concurrently and collect the report (data-model.md ScanReport).
/// Progress goes to stderr; a failing chain is marked skipped and the others continue.
/// Each time a chain finishes, `on_new` receives the deviations that became known with it
/// (pairs involving that chain and chains already done), highest spread first (003 FR-302), plus
/// each chain's wrapped-native USD price seen so far (keyed by chain key; for 004 execution-cost
/// gas estimates — not every chain has one, e.g. if its native/stable pool wasn't found).
pub async fn run(
    config: &ScanConfig,
    lists: &[TokenList],
    mut on_new: impl FnMut(Vec<Deviation>, &BTreeMap<String, UsdPrice>),
) -> ScanReport {
    let started_at = Timestamp::now();
    let (assets, skipped) = tokens::group_assets(lists, &config.chains);
    eprintln!(
        "{} assets ({} on ≥ 2 chains) from {} token lists",
        assets.len(),
        assets.iter().filter(|a| a.members.len() >= 2).count(),
        lists.len()
    );
    let mut pending: FuturesUnordered<_> = config
        .chains
        .iter()
        .map(|(key, chain)| scan_chain(key, chain, config, &assets))
        .collect();

    let mut chains = Vec::new();
    let mut venue_prices = Vec::new();
    let mut native_by_chain: BTreeMap<String, UsdPrice> = BTreeMap::new();
    while let Some((coverage, prices, native_usd)) = pending.next().await {
        if let Some(native) = native_usd {
            native_by_chain.insert(coverage.key.clone(), native);
        }
        let new = deviation::new_deviations(&venue_prices, &prices, &config.settings);
        if !new.is_empty() {
            on_new(new, &native_by_chain);
        }
        chains.push(coverage);
        venue_prices.extend(prices);
    }
    // Completion order varies; report in config order as before.
    chains.sort_by(|a, b| a.key.cmp(&b.key));
    venue_prices
        .sort_by(|a, b| (&a.chain_key, a.asset, a.venue).cmp(&(&b.chain_key, b.asset, b.venue)));
    let deviations = deviation::deviations(&venue_prices, &config.settings);
    ScanReport {
        started_at,
        finished_at: Timestamp::now(),
        settings: config.settings.clone(),
        venue_count: config.venues.len(),
        token_lists: lists
            .iter()
            .map(|l| (l.name.clone(), l.version.clone()))
            .collect(),
        chains,
        skipped,
        venue_prices,
        deviations,
    }
}

async fn scan_chain(
    key: &str,
    chain: &ScanChain,
    config: &ScanConfig,
    assets: &[Asset],
) -> (ChainCoverage, Vec<VenuePrice>, Option<UsdPrice>) {
    let mut coverage = ChainCoverage::new(key, &chain.name);
    let progress = |msg: String| eprintln!("{key}: {msg}");
    let venues: Vec<(usize, &Venue)> = config
        .venues
        .iter()
        .enumerate()
        .filter(|(_, v)| v.chain == key)
        .collect();
    let url = match chain.rpc_url.parse() {
        Ok(url) => url,
        Err(e) => {
            coverage.status = ChainStatus::Skipped(format!("invalid rpc_url: {e}"));
            return (coverage, Vec::new(), None);
        }
    };
    let provider = ProviderBuilder::new().connect_http(url).erased();
    let fetched = match fetch::fetch_chain(
        &provider,
        chain,
        &venues,
        assets,
        &config.settings,
        progress,
    )
    .await
    {
        Ok(f) => f,
        Err(e) => {
            let reason =
                crate::format::first_line(&redact_url(&e.to_string(), &chain.rpc_url), 120);
            progress(format!("skipped: {reason}"));
            coverage.status = ChainStatus::Skipped(reason);
            return (coverage, Vec::new(), None);
        }
    };
    coverage.block = Some(fetched.block);
    coverage.tokens = fetched.tokens;
    coverage.candidates = fetched.candidates;
    coverage.pools_found = fetched.pools_found;
    coverage.pools_read = fetched.pools.len();
    coverage.dropped = fetched.dropped;
    coverage.read_retried = fetched.read_retried;
    let (prices, native_usd) = price_chain(
        key,
        chain,
        &config.venues,
        assets,
        &fetched.pools,
        fetched.block,
        &mut coverage.dropped,
    );
    coverage.assets_priced = prices
        .iter()
        .map(|p| p.asset)
        .collect::<BTreeSet<_>>()
        .len();
    (coverage, prices, native_usd)
}

/// Value every pool of one chain (wrapped-native USD first) and keep one pool per (asset, venue).
/// Dropped pools are counted by reason into `dropped`; the chain's wrapped-native USD price (if
/// found) is returned alongside for 004 execution-cost gas estimates.
fn price_chain(
    key: &str,
    chain: &ScanChain,
    venues: &[Venue],
    assets: &[Asset],
    pools: &[PoolState],
    block: u64,
    dropped: &mut BTreeMap<String, usize>,
) -> (Vec<VenuePrice>, Option<UsdPrice>) {
    let native = valuation::native_usd(pools, chain);
    let mut by_venue: BTreeMap<(usize, usize), Vec<VenuePrice>> = BTreeMap::new();
    for p in pools.iter().filter(|p| p.asset != valuation::NATIVE_ONLY) {
        let valued = valuation::quote_usd(&p.quote, chain, native)
            .ok_or(valuation::NO_QUOTE_PRICE)
            .and_then(|q| valuation::value_pool(p, Some(q)).map(|v| (v, q)));
        match valued {
            Ok(((price_usd, tvl_usd), quote_usd)) => by_venue
                .entry((p.asset, p.venue))
                .or_default()
                .push(VenuePrice {
                    asset: p.asset,
                    asset_label: assets[p.asset].label.clone(),
                    venue: p.venue,
                    chain_key: key.to_string(),
                    chain_name: chain.name.clone(),
                    dex: venues[p.venue].name.clone(),
                    fee: p.fee,
                    pair: format!("{}/{}", p.asset_token.symbol, p.quote.symbol),
                    pool: p.address,
                    price_usd,
                    tvl_usd,
                    block,
                    asset_token: p.asset_token.clone(),
                    quote_token: p.quote.clone(),
                    quote_usd,
                }),
            Err(reason) => *dropped.entry(reason.to_string()).or_default() += 1,
        }
    }
    let prices = by_venue
        .values()
        .filter_map(|candidates| valuation::choose_venue_pool(candidates).cloned())
        .collect();
    (prices, native)
}

/// Replace the RPC URL (as configured or as normalized by the HTTP client) so API keys embedded in
/// it never reach logs, Telegram or output files.
pub(crate) fn redact_url(text: &str, rpc_url: &str) -> String {
    let mut forms = vec![rpc_url.to_string()];
    if let Ok(url) = rpc_url.parse::<reqwest::Url>() {
        forms.push(url.to_string());
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    forms
        .iter()
        .filter(|f| !f.is_empty())
        .fold(text.to_string(), |t, f| t.replace(f.as_str(), "<rpc_url>"))
}

#[cfg(test)]
mod tests {
    use alloy::primitives::{Address, U256};

    use super::*;
    use crate::config::{DexKind, Token};

    fn token(symbol: &str, n: u8, decimals: u8) -> Token {
        Token {
            symbol: symbol.into(),
            address: Address::with_last_byte(n),
            decimals,
        }
    }

    #[test]
    fn rpc_url_is_redacted_in_both_forms() {
        let url = "https://RPC.example.com?key=SECRET";
        let normalized = "error sending request for url (https://rpc.example.com/?key=SECRET)";
        assert_eq!(
            redact_url(normalized, url),
            "error sending request for url (<rpc_url>)"
        );
        let raw = "bad https://RPC.example.com?key=SECRET here";
        assert_eq!(redact_url(raw, url), "bad <rpc_url> here");
        assert_eq!(redact_url("timeout after 20s", url), "timeout after 20s");
    }

    #[test]
    fn native_only_pool_prices_native_quotes_without_a_venue_price() {
        let chain = ScanChain {
            name: "Ethereum".into(),
            chain_id: 1,
            rpc_url: String::new(),
            wrapped_native: token("WETH", 0x50, 18),
            // 24 decimals (not realistic for USDC) keeps the "raw price 1" trick below value_pool's
            // sanity cap on implausible prices; the test only cares about relative values.
            stables: vec![token("USDC", 0x60, 24)],
            l1_fee: None,
            send_rpc_url: None,
            explorer: None,
        };
        let venues = [Venue {
            name: "Uniswap v3".into(),
            kind: DexKind::UniswapV3,
            chain: "ethereum".into(),
            factory: Address::with_last_byte(0xff),
            quoter: None,
            router: None,
        }];
        let (weth, usdc, uni) = (
            chain.wrapped_native.clone(),
            chain.stables[0].clone(),
            token("UNI", 0x20, 18),
        );
        let assets = [Asset {
            id: 0,
            label: "UNI".into(),
            members: BTreeMap::from([(1, uni.clone())]),
        }];
        let e = |n: u8| U256::from(10u8).pow(U256::from(n));
        let state = |asset, a: &Token, q: &Token, n: u8, bal_a, bal_q| PoolState {
            venue: 0,
            asset,
            asset_token: a.clone(),
            quote: q.clone(),
            fee: 500,
            address: Address::with_last_byte(n),
            sqrt_price_x96: U256::from(1u8) << 96,
            bal_asset: bal_a,
            bal_quote: bal_q,
        };
        let pools = [
            state(valuation::NATIVE_ONLY, &weth, &usdc, 1, e(18), e(24)),
            state(0, &uni, &weth, 2, e(18), e(18)),
        ];
        let mut dropped = BTreeMap::new();
        let (prices, _native) = price_chain(
            "ethereum",
            &chain,
            &venues,
            &assets,
            &pools,
            1,
            &mut dropped,
        );
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(prices.len(), 1, "only UNI gets a venue price");
        assert_eq!(prices[0].asset, 0);
        // UNI = 1 WETH, WETH priced from the native-only pool (raw price 1, so a tiny but nonzero USD).
        assert_eq!(prices[0].price_usd, U256::from(10u8).pow(U256::from(12u8)));
        // What a profit estimate needs to quote and value the swap (specs/004).
        assert_eq!(prices[0].asset_token, uni);
        assert_eq!(prices[0].quote_token, weth);
        assert_eq!(prices[0].quote_usd, U256::from(10u8).pow(U256::from(12u8)));
    }

    #[test]
    fn price_chain_values_native_quotes_and_keeps_one_pool_per_venue() {
        let chain = ScanChain {
            name: "Ethereum".into(),
            chain_id: 1,
            rpc_url: String::new(),
            wrapped_native: token("WETH", 0x50, 18),
            // 24 decimals (not realistic for USDC) keeps the "raw price 1" trick below value_pool's
            // sanity cap on implausible prices; the test only cares about relative values.
            stables: vec![token("USDC", 0x60, 24)],
            l1_fee: None,
            send_rpc_url: None,
            explorer: None,
        };
        let venue = |name: &str| Venue {
            name: name.into(),
            kind: DexKind::UniswapV3,
            chain: "ethereum".into(),
            factory: Address::with_last_byte(0xff),
            quoter: None,
            router: None,
        };
        let venues = [venue("Uniswap v3"), venue("PancakeSwap v3")];
        let weth = chain.wrapped_native.clone();
        let usdc = chain.stables[0].clone();
        let uni = token("UNI", 0x20, 18);
        let assets = [
            Asset {
                id: 0,
                label: "WETH".into(),
                members: BTreeMap::from([(1, weth.clone())]),
            },
            Asset {
                id: 1,
                label: "UNI".into(),
                members: BTreeMap::from([(1, uni.clone())]),
            },
        ];
        // sqrtPriceX96 = 2^96 → raw price 1 (token1 per token0).
        let one = U256::from(1u8) << 96;
        let e = |n: u8| U256::from(10u8).pow(U256::from(n));
        let pool = |venue, asset, a: &Token, q: &Token, fee, n: u8, bal_a, bal_q| PoolState {
            venue,
            asset,
            asset_token: a.clone(),
            quote: q.clone(),
            fee,
            address: Address::with_last_byte(n),
            sqrt_price_x96: one,
            bal_asset: bal_a,
            bal_quote: bal_q,
        };
        let pools = [
            // WETH (0x50) is token0: raw 1 with 18/24 decimals → a tiny but nonzero USD per WETH
            // (any value works here, as long as it clears value_pool's sanity cap)
            pool(0, 0, &weth, &usdc, 500, 1, e(18), e(24)),
            // UNI/WETH: equal decimals, raw 1 → 1 WETH per UNI
            pool(0, 1, &uni, &weth, 3000, 2, e(18), e(18)),
            pool(
                0,
                1,
                &uni,
                &weth,
                500,
                3,
                U256::from(5u8) * e(18),
                U256::from(5u8) * e(18),
            ),
            pool(1, 1, &uni, &weth, 500, 4, e(18), e(18)),
            // uninitialized pool → dropped
            PoolState {
                sqrt_price_x96: U256::ZERO,
                ..pool(1, 1, &uni, &usdc, 100, 5, e(18), e(24))
            },
        ];
        let mut dropped = BTreeMap::new();
        let (prices, _native) = price_chain(
            "ethereum",
            &chain,
            &venues,
            &assets,
            &pools,
            42,
            &mut dropped,
        );
        assert_eq!(dropped.get(valuation::ZERO_LIQUIDITY), Some(&1));
        // WETH on venue 0, UNI on venues 0 and 1
        assert_eq!(prices.len(), 3);
        let weth_price = prices.iter().find(|p| p.asset == 0).unwrap().price_usd;
        let uni0 = prices
            .iter()
            .find(|p| p.asset == 1 && p.venue == 0)
            .unwrap();
        assert_eq!(uni0.pool, Address::with_last_byte(3), "highest TVL pool");
        assert_eq!(uni0.price_usd, weth_price, "UNI = 1 WETH");
        assert_eq!(uni0.pair, "UNI/WETH");
        assert_eq!(uni0.dex, "Uniswap v3");
        assert_eq!(uni0.chain_name, "Ethereum");
        assert_eq!(uni0.block, 42);
        let uni1 = prices
            .iter()
            .find(|p| p.asset == 1 && p.venue == 1)
            .unwrap();
        assert_eq!(uni1.dex, "PancakeSwap v3");
    }
}
