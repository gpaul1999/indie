//! Scan report: terminal table and coverage (contracts/cli-scan.md), CSV/JSON files (contracts/output.md).

use std::collections::BTreeMap;

use alloy::primitives::U256;
use comfy_table::{Table, presets::UTF8_FULL_CONDENSED};
use jiff::Timestamp;

use super::config::ScanSettings;
use super::deviation::Deviation;
use super::tokens::Skipped;
use super::valuation::VenuePrice;
use crate::format::{format_price, format_spread, group_thousands};
use crate::price::UsdPrice;

#[derive(Debug, Clone, PartialEq)]
pub enum ChainStatus {
    Ok,
    Skipped(String),
}

/// Per-chain coverage (data-model.md Coverage).
#[derive(Debug, Clone)]
pub struct ChainCoverage {
    pub key: String,
    pub name: String,
    pub status: ChainStatus,
    pub block: Option<u64>,
    pub tokens: usize,
    pub candidates: usize,
    pub pools_found: usize,
    pub pools_read: usize,
    pub dropped: BTreeMap<String, usize>,
    pub assets_priced: usize,
}

impl ChainCoverage {
    pub fn new(key: &str, name: &str) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            status: ChainStatus::Ok,
            block: None,
            tokens: 0,
            candidates: 0,
            pools_found: 0,
            pools_read: 0,
            dropped: BTreeMap::new(),
            assets_priced: 0,
        }
    }
}

/// Everything one scan produced (data-model.md ScanReport).
#[derive(Debug, Clone)]
pub struct ScanReport {
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub settings: ScanSettings,
    pub venue_count: usize,
    /// (name, version)
    pub token_lists: Vec<(String, String)>,
    pub chains: Vec<ChainCoverage>,
    pub skipped: Vec<Skipped>,
    pub venue_prices: Vec<VenuePrice>,
    pub deviations: Vec<Deviation>,
}

/// Header, the top `top` deviations, then the coverage summary (no colours).
pub fn render_terminal(report: &ScanReport, top: usize) -> String {
    let s = &report.settings;
    let mut out = format!(
        "Scan {} · {} venues · {} chains\n",
        utc(report.started_at),
        report.venue_count,
        report.chains.len()
    );
    if report.deviations.is_empty() {
        out += &format!(
            "No deviations ≥ {} with TVL ≥ {} USD on both sides.\n",
            format_spread(Some(U256::from(s.min_spread_bps) * U256::from(100u8))),
            group_thousands(&s.min_tvl_usd.to_string())
        );
    } else {
        let mut table = Table::new();
        table.load_style(UTF8_FULL_CONDENSED);
        table.force_no_tty();
        table.set_header([
            "#",
            "Asset",
            "Cheaper (chain · DEX · fee)",
            "Pair",
            "Price",
            "More expensive (chain · DEX · fee)",
            "Pair",
            "Price",
            "Type",
            "Spread",
            "TVL cheap",
            "TVL dear",
        ]);
        for (i, d) in report.deviations.iter().take(top).enumerate() {
            let mut spread = format_spread(Some(d.spread_bp100));
            if d.suspect {
                spread += " ⚠ suspect";
            }
            table.add_row([
                (i + 1).to_string(),
                d.low.asset_label.clone(),
                venue_label(&d.low),
                d.low.pair.clone(),
                format_usd_adaptive(d.low.price_usd),
                venue_label(&d.high),
                d.high.pair.clone(),
                format_usd_adaptive(d.high.price_usd),
                d.kind.as_str().to_string(),
                spread,
                format_usd_whole(d.low.tvl_usd),
                format_usd_whole(d.high.tvl_usd),
            ]);
        }
        out += &format!("{table}\n");
        if report.deviations.len() > top {
            out += &format!(
                "Showing top {top} of {} deviations (the CSV/JSON files contain all).\n",
                report.deviations.len()
            );
        }
    }

    out += "\nCoverage:\n";
    for c in &report.chains {
        match &c.status {
            ChainStatus::Skipped(reason) => out += &format!("  {}: skipped — {reason}\n", c.name),
            ChainStatus::Ok => {
                let block = c
                    .block
                    .map_or("?".into(), |b| group_thousands(&b.to_string()));
                out += &format!(
                    "  {}: ok · block {block} · {} tokens · {} candidates · {} pools found · {} read · {} assets priced",
                    c.name, c.tokens, c.candidates, c.pools_found, c.pools_read, c.assets_priced
                );
                if !c.dropped.is_empty() {
                    let dropped: Vec<String> =
                        c.dropped.iter().map(|(r, n)| format!("{r} {n}")).collect();
                    out += &format!(" · dropped: {}", dropped.join(", "));
                }
                out += "\n";
            }
        }
    }
    out += &format!(
        "  Total: {} venue prices, {} deviations\n",
        report.venue_prices.len(),
        report.deviations.len()
    );
    if !report.skipped.is_empty() {
        out += &format!("Skipped token-list entries: {}\n", report.skipped.len());
        for k in report.skipped.iter().take(SKIPPED_SHOWN) {
            out += &format!("  {}: {}\n", k.item, k.reason);
        }
        if report.skipped.len() > SKIPPED_SHOWN {
            out += &format!(
                "  … and {} more (see the JSON file)\n",
                report.skipped.len() - SKIPPED_SHOWN
            );
        }
    }
    out
}

const SKIPPED_SHOWN: usize = 10;

/// `2026-12-16T14:05:09Z`
pub fn utc(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// e.g. `Arbitrum · Uniswap v3 · 0.05%`
fn venue_label(v: &VenuePrice) -> String {
    format!("{} · {} · {}", v.chain_name, v.dex, format_fee(v.fee))
}

/// Fee in hundredths of a basis point (v3 units) → `0.05%`, `0.3%`, `1%`.
fn format_fee(fee: u32) -> String {
    let frac = format!("{:04}", fee % 10_000);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{}%", fee / 10_000)
    } else {
        format!("{}.{frac}%", fee / 10_000)
    }
}

/// Whole USD with thousands separators, rounded half-up.
fn format_usd_whole(value: UsdPrice) -> String {
    let unit = U256::from(10u8).pow(U256::from(18u8));
    group_thousands(&((value + unit / U256::from(2u8)) / unit).to_string())
}

/// ≥ 1 USD → `"1,234.57"`; below 1 USD → at least 4 significant decimals (`"0.00001235"`), round-half-up.
pub fn format_usd_adaptive(value: UsdPrice) -> String {
    let unit = U256::from(10u8).pow(U256::from(18u8));
    if value >= unit || value.is_zero() {
        return format_price(value);
    }
    let leading_zeros = 18 - value.to_string().len();
    let decimals = (leading_zeros + 4).min(18);
    let scale = U256::from(10u8).pow(U256::from(18 - decimals));
    let scaled = (value + scale / U256::from(2u8)) / scale;
    let one = U256::from(10u8).pow(U256::from(decimals));
    format!(
        "{}.{:0>width$}",
        scaled / one,
        (scaled % one).to_string(),
        width = decimals
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use alloy::primitives::Address;

    use super::*;
    use crate::scan::deviation::DeviationKind;

    pub fn e(n: u8) -> U256 {
        U256::from(10u8).pow(U256::from(n))
    }

    pub fn venue_price(
        chain: &str,
        dex: &str,
        fee: u32,
        price: U256,
        tvl_whole: u64,
    ) -> VenuePrice {
        VenuePrice {
            asset: 0,
            asset_label: "ARB".into(),
            venue: 0,
            chain_key: chain.to_lowercase(),
            chain_name: chain.into(),
            dex: dex.into(),
            fee,
            pair: "ARB/USDC".into(),
            pool: Address::with_last_byte(1),
            price_usd: price,
            tvl_usd: U256::from(tvl_whole) * e(18),
            block: 100,
        }
    }

    pub fn sample_report() -> ScanReport {
        let low = venue_price("Arbitrum", "Uniswap v3", 500, e(18), 2_000_000);
        let mut high = venue_price(
            "Ethereum",
            "Uniswap v3",
            3000,
            U256::from(1012u64) * e(15),
            400_000,
        );
        high.pair = "ARB/WETH".into();
        high.block = 200;
        let mut suspect_low = venue_price(
            "Base",
            "PancakeSwap v3",
            2500,
            U256::from(5u64) * e(17),
            60_000,
        );
        suspect_low.asset_label = "FOO, Inc".into();
        let mut suspect_high = suspect_low.clone();
        suspect_high.chain_name = "BNB Chain".into();
        suspect_high.price_usd = e(18);
        let mut ok = ChainCoverage::new("arbitrum", "Arbitrum");
        ok.block = Some(412_345_678);
        ok.candidates = 812;
        ok.pools_found = 143;
        ok.pools_read = 140;
        ok.dropped.insert("call failed".into(), 3);
        ok.assets_priced = 95;
        let mut bad = ChainCoverage::new("bnb", "BNB Chain");
        bad.status = ChainStatus::Skipped("timeout".into());
        ScanReport {
            started_at: "2026-12-16T14:05:09Z".parse().unwrap(),
            finished_at: "2026-12-16T14:06:40Z".parse().unwrap(),
            settings: ScanSettings::default(),
            venue_count: 11,
            token_lists: vec![("Uniswap Labs Default".into(), "23.0.0".into())],
            chains: vec![ok, bad],
            skipped: vec![Skipped {
                item: "BIG on chain 1".into(),
                reason: "decimals 40 > 36".into(),
            }],
            venue_prices: vec![low.clone(), high.clone()],
            deviations: vec![
                Deviation {
                    low: suspect_low,
                    high: suspect_high,
                    kind: DeviationKind::CrossChain,
                    spread_bp100: U256::from(1_000_000u64),
                    suspect: true,
                },
                Deviation {
                    low,
                    high,
                    kind: DeviationKind::CrossChain,
                    spread_bp100: U256::from(12_000u64),
                    suspect: false,
                },
            ],
        }
    }

    #[test]
    fn terminal_has_header_columns_rows_and_coverage() {
        let out = render_terminal(&sample_report(), 30);
        assert!(
            out.starts_with("Scan 2026-12-16T14:05:09Z · 11 venues · 2 chains\n"),
            "{out}"
        );
        for col in [
            "Asset",
            "Cheaper (chain · DEX · fee)",
            "Pair",
            "Price",
            "More expensive (chain · DEX · fee)",
            "Type",
            "Spread",
            "TVL cheap",
            "TVL dear",
        ] {
            assert!(out.contains(col), "missing column {col}");
        }
        let row = out.lines().find(|l| l.contains("ARB/WETH")).unwrap();
        for cell in [
            "Arbitrum · Uniswap v3 · 0.05%",
            "Ethereum · Uniswap v3 · 0.3%",
            "1.00",
            "1.01",
            "cross-chain",
            "1.20%",
            "2,000,000",
            "400,000",
        ] {
            assert!(row.contains(cell), "row lacks {cell}: {row}");
        }
        let suspect = out
            .lines()
            .find(|l| l.contains("Base · PancakeSwap v3 · 0.25%"))
            .unwrap();
        assert!(
            suspect.contains("100.00% ⚠ suspect") && suspect.contains("0.5000"),
            "{suspect}"
        );
        let cov = out
            .lines()
            .find(|l| l.contains("Arbitrum") && l.contains("block"))
            .unwrap();
        assert!(
            cov.contains("412,345,678")
                && cov.contains("812 candidates")
                && cov.contains("143 pools"),
            "{cov}"
        );
        assert!(cov.contains("call failed 3"), "{cov}");
        assert!(
            out.lines()
                .any(|l| l.contains("BNB Chain") && l.contains("skipped") && l.contains("timeout"))
        );
        assert!(out.contains("decimals 40 > 36"));
        assert!(!out.contains('\x1b'));
    }

    #[test]
    fn terminal_shows_only_top_rows() {
        let out = render_terminal(&sample_report(), 1);
        assert!(out.contains("⚠ suspect"));
        assert!(!out.contains("ARB/WETH"));
        assert!(out.contains("top 1 of 2"));
    }

    #[test]
    fn adaptive_usd_format() {
        assert_eq!(
            format_usd_adaptive(U256::from(1_234_567u64) * e(15)),
            "1,234.57"
        );
        assert_eq!(format_usd_adaptive(e(18)), "1.00");
        assert_eq!(format_usd_adaptive(U256::from(5u64) * e(17)), "0.5000");
        assert_eq!(
            format_usd_adaptive(U256::from(12_345_678u64) * e(6)),
            "0.00001235"
        );
        assert_eq!(
            format_usd_adaptive(U256::from(12_344_999u64) * e(6)),
            "0.00001234"
        );
        assert_eq!(
            format_usd_adaptive(U256::from(999_996u64) * e(12)),
            "1.0000"
        );
        assert_eq!(
            format_usd_adaptive(U256::from(1u64)),
            "0.000000000000000001"
        );
        assert_eq!(format_usd_adaptive(U256::ZERO), "0.00");
    }
}
