//! DEX↔CEX candidates (specs/006 D5): per asset and exchange, the deepest DEX pool on a chain where the
//! exchange lists the token, against the exchange's executable price (bid when the DEX is cheaper, ask
//! when the exchange is), with the scan's spread thresholds.

use std::collections::BTreeMap;

use alloy::primitives::U256;

use super::{CexBook, Exchange, Market};
use crate::price::one_usd;
use crate::scan::config::CexSettings;
use crate::scan::config::ScanSettings;
use crate::scan::valuation::VenuePrice;
use crate::spread::{bps_to_bp100, spread_bp100};

/// A DEX pool and an exchange pricing the same token apart.
#[derive(Debug, Clone, PartialEq)]
pub struct CexDeviation {
    pub dex: VenuePrice,
    pub market: Market,
    /// `true`: buy on the DEX, deposit, sell on the exchange. `false`: buy on the exchange, withdraw,
    /// sell on the DEX.
    pub dex_cheap: bool,
    /// percent × 10^4, against the cheaper side.
    pub spread_bp100: U256,
}

/// Candidates, largest spread first, at most `cex.max_depth_calls` per exchange (each needs an order book).
pub fn candidates(
    prices: &[VenuePrice],
    book: &CexBook,
    settings: &ScanSettings,
    cex: &CexSettings,
) -> Vec<CexDeviation> {
    let min_tvl = U256::from(settings.min_tvl_usd) * one_usd();
    let (min, max) = (
        bps_to_bp100(settings.min_spread_bps),
        bps_to_bp100(settings.suspect_spread_bps),
    );
    // (asset, exchange) → deepest pool with a market on its chain.
    let mut deepest: BTreeMap<(usize, Exchange), (&VenuePrice, Market)> = BTreeMap::new();
    for v in prices.iter().filter(|v| v.tvl_usd >= min_tvl) {
        for m in book.markets(&v.chain_key, v.asset_token.address, cex.min_volume_usd) {
            let key = (v.asset, m.exchange());
            if deepest.get(&key).is_none_or(|(d, _)| v.tvl_usd > d.tvl_usd) {
                deepest.insert(key, (v, m));
            }
        }
    }
    let mut out: Vec<CexDeviation> = deepest
        .into_values()
        .filter_map(|(v, m)| {
            let (bid, ask) = (m.bid_usd()?, m.ask_usd()?);
            let (dex_cheap, spread) = if v.price_usd < bid {
                (true, spread_bp100(v.price_usd, bid)?)
            } else if ask < v.price_usd {
                (false, spread_bp100(ask, v.price_usd)?)
            } else {
                return None;
            };
            // Only transfers the exchange allows on that network.
            let open = if dex_cheap {
                m.net.deposit
            } else {
                m.net.withdraw
            };
            (open && spread >= min && spread <= max).then(|| CexDeviation {
                dex: v.clone(),
                market: m,
                dex_cheap,
                spread_bp100: spread,
            })
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.spread_bp100));
    let mut per_exchange: BTreeMap<Exchange, usize> = BTreeMap::new();
    out.retain(|c| {
        let n = per_exchange.entry(c.market.exchange()).or_default();
        *n += 1;
        *n <= cex.max_depth_calls
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cex::book::Dec;
    use crate::cex::{CoinNetwork, Ticker};
    use crate::scan::config::ScanConfig;
    use crate::scan::valuation::test_token;
    use alloy::primitives::Address;

    fn addr(n: u8) -> Address {
        Address::with_last_byte(n)
    }

    fn venue(asset: usize, chain: &str, token: Address, price_cents: u64, tvl: u64) -> VenuePrice {
        let mut asset_token = test_token("UNI", 18);
        asset_token.address = token;
        VenuePrice {
            asset,
            asset_label: "UNI".into(),
            venue: 0,
            chain_key: chain.into(),
            chain_name: chain.into(),
            dex: "Uniswap v3".into(),
            fee: 3000,
            pair: "UNI/USDC".into(),
            pool: addr(99),
            price_usd: U256::from(price_cents) * U256::from(10u8).pow(U256::from(16u8)),
            tvl_usd: U256::from(tvl) * one_usd(),
            block: 1,
            asset_token,
            quote_token: test_token("USDC", 6),
            quote_usd: one_usd(),
        }
    }

    fn book(deposit: bool, withdraw: bool) -> CexBook {
        let config = ScanConfig::default_config();
        let mut book = CexBook::default();
        let net = |network: &str, token: Address| CoinNetwork {
            coin: "UNI".into(),
            network: network.into(),
            contract: token.to_string(),
            deposit,
            withdraw,
            fee: None,
            confirms: None,
            multiplier: U256::from(1u8),
        };
        book.set_coins(
            Exchange::Kucoin,
            Ok(vec![net("eth", addr(1)), net("base", addr(2))]),
            &config,
        );
        book.set_tickers(
            Exchange::Kucoin,
            vec![Ticker {
                coin: "UNI".into(),
                quote: "USDT".into(),
                bid: Dec::parse("6.00").unwrap(),
                ask: Dec::parse("6.02").unwrap(),
                volume_usd: Dec::parse("1000000").unwrap(),
            }],
        );
        book
    }

    fn settings() -> (ScanSettings, CexSettings) {
        let c = ScanConfig::default_config();
        (c.settings, c.cex)
    }

    #[test]
    fn deepest_pool_against_the_executable_side() {
        let (s, x) = settings();
        let prices = vec![
            // Same asset on two chains: the deeper pool (base) is compared.
            venue(7, "ethereum", addr(1), 590, 100_000),
            venue(7, "base", addr(2), 580, 900_000),
            // Too shallow.
            venue(8, "base", addr(2), 100, 10),
        ];
        let c = candidates(&prices, &book(true, true), &s, &x);
        assert_eq!(c.len(), 1);
        assert!(c[0].dex_cheap);
        assert_eq!(c[0].dex.chain_key, "base");
        // (6.00 − 5.80) / 5.80 = 3.4482 %.
        assert_eq!(c[0].spread_bp100, U256::from(34_482u64));
    }

    #[test]
    fn exchange_cheaper_needs_withdrawals() {
        let (s, x) = settings();
        let prices = vec![venue(7, "base", addr(2), 630, 900_000)];
        let c = candidates(&prices, &book(true, true), &s, &x);
        assert!(!c[0].dex_cheap, "ask 6.02 < 6.30");
        assert!(candidates(&prices, &book(true, false), &s, &x).is_empty());
        // Inside the spread or below the threshold: nothing.
        let prices = vec![venue(7, "base", addr(2), 601, 900_000)];
        assert!(candidates(&prices, &book(true, true), &s, &x).is_empty());
    }

    #[test]
    fn suspect_spreads_and_caps() {
        let (s, mut x) = settings();
        // 2× (a wrong multiplier, say) is above suspect_spread_bps.
        let prices = vec![venue(7, "base", addr(2), 300, 900_000)];
        assert!(candidates(&prices, &book(true, true), &s, &x).is_empty());
        x.max_depth_calls = 1;
        let prices = vec![
            venue(7, "base", addr(2), 580, 900_000),
            venue(9, "ethereum", addr(1), 570, 900_000),
        ];
        let c = candidates(&prices, &book(true, true), &s, &x);
        assert_eq!(c.len(), 1, "one order book per exchange");
        assert_eq!(c[0].dex.asset, 9, "largest spread kept");
    }
}
