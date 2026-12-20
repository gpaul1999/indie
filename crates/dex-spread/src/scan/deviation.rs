//! Pairwise price deviations between venues of the same asset (data-model.md Deviation).

use alloy::primitives::U256;

use super::config::ScanSettings;
use super::valuation::VenuePrice;
use crate::price::one_usd;
use crate::spread::{bps_to_bp100, spread_bp100};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviationKind {
    CrossChain,
    SameChain,
}

impl DeviationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DeviationKind::CrossChain => "cross-chain",
            DeviationKind::SameChain => "same-chain",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Deviation {
    pub low: VenuePrice,
    pub high: VenuePrice,
    pub kind: DeviationKind,
    /// percent × 10^4
    pub spread_bp100: U256,
}

/// One row per unordered pair of venue prices of the same asset, filtered and sorted (data-model.md).
pub fn deviations(prices: &[VenuePrice], settings: &ScanSettings) -> Vec<Deviation> {
    let min_tvl = U256::from(settings.min_tvl_usd) * one_usd();
    let min_spread = bps_to_bp100(settings.min_spread_bps);
    let suspect_above = bps_to_bp100(settings.suspect_spread_bps);

    let mut out = Vec::new();
    for (i, x) in prices.iter().enumerate() {
        for y in &prices[i + 1..] {
            if x.asset != y.asset {
                continue;
            }
            // Cheaper side is `low`; equal prices go by config venue order.
            let (low, high) = if (x.price_usd, x.venue) <= (y.price_usd, y.venue) {
                (x, y)
            } else {
                (y, x)
            };
            if low.tvl_usd < min_tvl || high.tvl_usd < min_tvl {
                continue;
            }
            let Some(spread_bp100) = spread_bp100(low.price_usd, high.price_usd) else {
                continue;
            };
            // Above suspect_spread_bps is near-certainly a bad mapping (symbol collision,
            // mismatched decimals, empty-liquidity pool) rather than a real spread; drop it
            // rather than report a number nobody could act on.
            if spread_bp100 < min_spread || spread_bp100 > suspect_above {
                continue;
            }
            out.push(Deviation {
                low: low.clone(),
                high: high.clone(),
                kind: if low.chain_key == high.chain_key {
                    DeviationKind::SameChain
                } else {
                    DeviationKind::CrossChain
                },
                spread_bp100,
            });
        }
    }
    out.sort_by(|a, b| {
        b.spread_bp100
            .cmp(&a.spread_bp100)
            .then(b.min_tvl().cmp(&a.min_tvl()))
            .then(a.low.asset_label.cmp(&b.low.asset_label))
    });
    out
}

/// Deviations that involve at least one price from `new` (a chain that just finished), given the prices
/// of chains already done; sorted like `deviations`. Pairs within `done` were reported before.
pub fn new_deviations(
    done: &[VenuePrice],
    new: &[VenuePrice],
    settings: &ScanSettings,
) -> Vec<Deviation> {
    let is_new = |p: &VenuePrice| new.iter().any(|n| n.chain_key == p.chain_key);
    let all: Vec<VenuePrice> = done.iter().chain(new).cloned().collect();
    deviations(&all, settings)
        .into_iter()
        .filter(|d| is_new(&d.low) || is_new(&d.high))
        .collect()
}

impl Deviation {
    fn min_tvl(&self) -> U256 {
        self.low.tvl_usd.min(self.high.tvl_usd)
    }
}

#[cfg(test)]
mod tests {
    use alloy::primitives::Address;

    use super::*;

    /// `milli` thousandths of a dollar as UsdPrice.
    fn usd_milli(milli: u64) -> U256 {
        U256::from(milli) * U256::from(10u64).pow(U256::from(15u8))
    }

    fn vp(
        asset: usize,
        label: &str,
        venue: usize,
        chain: &str,
        price_milli: u64,
        tvl_usd: u64,
    ) -> VenuePrice {
        VenuePrice {
            asset,
            asset_label: label.into(),
            venue,
            chain_key: chain.into(),
            chain_name: chain.into(),
            dex: "Uniswap v3".into(),
            fee: 500,
            pair: format!("{label}/USDC"),
            pool: Address::with_last_byte(venue as u8),
            price_usd: usd_milli(price_milli),
            tvl_usd: U256::from(tvl_usd) * U256::from(10u64).pow(U256::from(18u8)),
            block: 7,
            asset_token: crate::scan::valuation::test_token("X", 18),
            quote_token: crate::scan::valuation::test_token("USDC", 6),
            quote_usd: crate::price::one_usd(),
        }
    }

    fn settings() -> ScanSettings {
        ScanSettings {
            min_tvl_usd: 1_000,
            min_spread_bps: 50,
            suspect_spread_bps: 5_000,
            ..ScanSettings::default()
        }
    }

    #[test]
    fn one_row_per_pair_with_low_high_and_kind() {
        let prices = [
            vp(0, "ARB", 0, "ethereum", 1_012, 5_000),
            vp(0, "ARB", 1, "arbitrum", 1_000, 5_000),
            vp(0, "ARB", 2, "arbitrum", 1_100, 5_000),
            vp(1, "UNI", 3, "base", 7_000, 5_000),
        ];
        let d = deviations(&prices, &settings());
        assert_eq!(d.len(), 3, "3 pairs for ARB, none for single-venue UNI");
        let eth_arb = d
            .iter()
            .find(|x| x.low.venue == 1 && x.high.venue == 0)
            .unwrap();
        assert_eq!(eth_arb.spread_bp100, U256::from(12_000u64));
        assert_eq!(eth_arb.kind, DeviationKind::CrossChain);
        let same = d
            .iter()
            .find(|x| x.low.venue == 1 && x.high.venue == 2)
            .unwrap();
        assert_eq!(same.kind, DeviationKind::SameChain);
        assert_eq!(same.spread_bp100, U256::from(100_000u64));
    }

    #[test]
    fn equal_prices_tie_by_venue_order_and_zero_low_skipped() {
        // A zero threshold (rejected by config validation) makes equal prices visible.
        let mut s = settings();
        s.min_spread_bps = 0;
        let prices = [
            vp(0, "X", 4, "a", 1_000, 5_000),
            vp(0, "X", 2, "b", 1_000, 5_000),
        ];
        let d = deviations(&prices, &s);
        assert_eq!((d[0].low.venue, d[0].high.venue), (2, 4));
        assert_eq!(d[0].spread_bp100, U256::ZERO);
        let prices = [
            vp(0, "X", 0, "a", 0, 5_000),
            vp(0, "X", 1, "b", 1_000, 5_000),
        ];
        assert!(deviations(&prices, &s).is_empty());
    }

    #[test]
    fn filters_spread_and_tvl_on_both_sides() {
        let prices = [
            vp(0, "A", 0, "x", 1_000, 5_000),
            vp(0, "A", 1, "y", 1_004, 5_000), // 0.4 % < 0.5 %
            vp(1, "B", 2, "x", 1_000, 5_000),
            vp(1, "B", 3, "y", 1_005, 5_000), // exactly 0.5 % → kept
            vp(2, "C", 4, "x", 1_000, 999),   // low side TVL too small
            vp(2, "C", 5, "y", 1_100, 5_000),
        ];
        let d = deviations(&prices, &settings());
        let labels: Vec<_> = d.iter().map(|x| x.low.asset_label.as_str()).collect();
        assert_eq!(labels, ["B"]);
        assert_eq!(d[0].spread_bp100, U256::from(5_000u64));
    }

    #[test]
    fn above_suspect_threshold_is_dropped() {
        let prices = [
            vp(0, "A", 0, "x", 1_000, 5_000),
            vp(0, "A", 1, "y", 1_500, 5_000), // exactly 50 % → kept
            vp(1, "B", 2, "x", 1_000, 5_000),
            vp(1, "B", 3, "y", 1_501, 5_000), // just above 50 % → dropped
        ];
        let d = deviations(&prices, &settings());
        assert!(d.iter().any(|x| x.low.asset_label == "A"));
        assert!(!d.iter().any(|x| x.low.asset_label == "B"));
    }

    #[test]
    fn sorted_by_spread_then_min_tvl_then_label() {
        let prices = [
            vp(0, "LOW", 0, "x", 1_000, 5_000),
            vp(0, "LOW", 1, "y", 1_010, 5_000),
            vp(1, "ZED", 2, "x", 1_000, 9_000),
            vp(1, "ZED", 3, "y", 1_020, 9_000),
            vp(2, "THIN", 4, "x", 1_000, 2_000),
            vp(2, "THIN", 5, "y", 1_020, 9_000),
            vp(3, "ABE", 6, "x", 1_000, 9_000),
            vp(3, "ABE", 7, "y", 1_020, 9_000),
        ];
        let d = deviations(&prices, &settings());
        let labels: Vec<_> = d.iter().map(|x| x.low.asset_label.as_str()).collect();
        assert_eq!(labels, ["ABE", "ZED", "THIN", "LOW"]);
    }

    #[test]
    fn new_deviations_only_involve_the_new_chain() {
        let done = [
            vp(0, "A", 0, "x", 1_000, 5_000),
            vp(0, "A", 1, "x", 1_100, 5_000), // x–x pair: already reported
        ];
        let new = [
            vp(0, "A", 2, "y", 1_050, 5_000),
            vp(0, "A", 3, "y", 1_200, 5_000),
        ];
        let d = new_deviations(&done, &new, &settings());
        let pairs: Vec<(usize, usize)> = d.iter().map(|x| (x.low.venue, x.high.venue)).collect();
        // 2 cross-chain pairs per new venue + 1 same-chain y–y pair, highest spread first
        assert_eq!(pairs, [(0, 3), (2, 3), (1, 3), (0, 2), (2, 1)]);
        assert!(
            d.iter()
                .all(|x| x.low.chain_key == "y" || x.high.chain_key == "y")
        );
        assert!(new_deviations(&done, &[], &settings()).is_empty());
        assert_eq!(new_deviations(&[], &new, &settings()).len(), 1);
    }
}
