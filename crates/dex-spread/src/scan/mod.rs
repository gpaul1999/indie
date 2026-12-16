//! Multichain spread scanner (specs/002-multichain-spread-scanner).

pub mod config;
pub mod deviation;
pub mod fetch;
pub mod report;
pub mod tokens;
pub mod valuation;

use std::collections::{BTreeMap, BTreeSet};

use alloy::providers::{Provider, ProviderBuilder};
use futures::future::join_all;
use jiff::Timestamp;

use crate::config::Venue;
use config::{ScanChain, ScanConfig};
use report::{ChainCoverage, ChainStatus, ScanReport};
use tokens::{Asset, TokenList};
use valuation::{PoolState, VenuePrice};

/// Scan every configured chain concurrently and collect the report (data-model.md ScanReport).
/// Progress goes to stderr; a failing chain is marked skipped and the others continue.
pub async fn run(config: &ScanConfig, lists: &[TokenList]) -> ScanReport {
    let started_at = Timestamp::now();
    let (assets, skipped) = tokens::group_assets(lists, &config.chains);
    eprintln!(
        "{} assets ({} on ≥ 2 chains) from {} token lists",
        assets.len(),
        assets.iter().filter(|a| a.members.len() >= 2).count(),
        lists.len()
    );
    let results = join_all(
        config
            .chains
            .iter()
            .map(|(key, chain)| scan_chain(key, chain, config, &assets)),
    )
    .await;

    let mut chains = Vec::new();
    let mut venue_prices = Vec::new();
    for (coverage, prices) in results {
        chains.push(coverage);
        venue_prices.extend(prices);
    }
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
) -> (ChainCoverage, Vec<VenuePrice>) {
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
            return (coverage, Vec::new());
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
            let reason = first_line(&e.to_string());
            progress(format!("skipped: {reason}"));
            coverage.status = ChainStatus::Skipped(reason);
            return (coverage, Vec::new());
        }
    };
    coverage.block = Some(fetched.block);
    coverage.tokens = fetched.tokens;
    coverage.candidates = fetched.candidates;
    coverage.pools_found = fetched.pools_found;
    coverage.pools_read = fetched.pools.len();
    coverage.dropped = fetched.dropped;
    let prices = price_chain(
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
    (coverage, prices)
}

/// Value every pool of one chain (wrapped-native USD first) and keep one pool per (asset, venue).
/// Dropped pools are counted by reason into `dropped`.
fn price_chain(
    key: &str,
    chain: &ScanChain,
    venues: &[Venue],
    assets: &[Asset],
    pools: &[PoolState],
    block: u64,
    dropped: &mut BTreeMap<String, usize>,
) -> Vec<VenuePrice> {
    let native = valuation::native_usd(pools, chain);
    let mut by_venue: BTreeMap<(usize, usize), Vec<VenuePrice>> = BTreeMap::new();
    for p in pools {
        let quote_usd = valuation::quote_usd(&p.quote, chain, native);
        match valuation::value_pool(p, quote_usd) {
            Ok((price_usd, tvl_usd)) => {
                by_venue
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
                    })
            }
            Err(reason) => *dropped.entry(reason.to_string()).or_default() += 1,
        }
    }
    by_venue
        .values()
        .filter_map(|candidates| valuation::choose_venue_pool(candidates).cloned())
        .collect()
}

/// First line of an error, at most 120 characters.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(120) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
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
    fn price_chain_values_native_quotes_and_keeps_one_pool_per_venue() {
        let chain = ScanChain {
            name: "Ethereum".into(),
            chain_id: 1,
            rpc_url: String::new(),
            wrapped_native: token("WETH", 0x50, 18),
            stables: vec![token("USDC", 0x60, 6)],
        };
        let venue = |name: &str| Venue {
            name: name.into(),
            kind: DexKind::UniswapV3,
            chain: "ethereum".into(),
            factory: Address::with_last_byte(0xff),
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
            // WETH (0x50) is token0: raw 1 with 18/6 decimals → 10^12 USD per WETH (any value works here)
            pool(0, 0, &weth, &usdc, 500, 1, e(18), e(6)),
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
                ..pool(1, 1, &uni, &usdc, 100, 5, e(18), e(6))
            },
        ];
        let mut dropped = BTreeMap::new();
        let prices = price_chain(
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
