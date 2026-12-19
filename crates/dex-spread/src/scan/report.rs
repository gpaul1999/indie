//! Scan report: terminal table and coverage (contracts/cli-scan.md), CSV/JSON files (contracts/output.md).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use alloy::primitives::U256;
use comfy_table::{Table, presets::UTF8_FULL_CONDENSED};
use jiff::Timestamp;
use serde_json::json;

use super::config::ScanSettings;
use super::deviation::Deviation;
use super::tokens::Skipped;
use super::valuation::VenuePrice;
use crate::format::{format_price, format_spread, group_thousands};
use crate::price::{UsdPrice, one_usd};
use crate::spread::bps_to_bp100;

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
    /// The pinned read failed once and was redone at a fresh block (research.md R5).
    pub read_retried: bool,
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
            read_retried: false,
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
            format_spread(Some(bps_to_bp100(s.min_spread_bps))),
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
                    c.name,
                    count(c.tokens),
                    count(c.candidates),
                    count(c.pools_found),
                    count(c.pools_read),
                    count(c.assets_priced)
                );
                if c.read_retried {
                    out += " · read retried at a fresh block";
                }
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

fn count(n: usize) -> String {
    group_thousands(&n.to_string())
}

/// `2026-12-16T14:05:09Z`
pub fn utc(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// e.g. `Arbitrum · Uniswap v3 · 0.05%`
pub(crate) fn venue_label(v: &VenuePrice) -> String {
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
pub(crate) fn format_usd_whole(value: UsdPrice) -> String {
    let unit = one_usd();
    group_thousands(&((value + unit / U256::from(2u8)) / unit).to_string())
}

/// ≥ 1 USD → `"1,234.57"`; below 1 USD → at least 4 significant decimals (`"0.00001235"`), round-half-up.
pub fn format_usd_adaptive(value: UsdPrice) -> String {
    let unit = one_usd();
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

/// One row per reported deviation, columns of contracts/output.md.
pub fn write_csv(report: &ScanReport, out: impl Write) -> anyhow::Result<()> {
    let mut w = csv::Writer::from_writer(out);
    w.write_record([
        "rank",
        "asset",
        "type",
        "spread_pct",
        "suspect",
        "low_chain",
        "low_dex",
        "low_fee_bps",
        "low_pair",
        "low_pool",
        "low_price_usd",
        "low_tvl_usd",
        "high_chain",
        "high_dex",
        "high_fee_bps",
        "high_pair",
        "high_pool",
        "high_price_usd",
        "high_tvl_usd",
        "low_block",
        "high_block",
    ])?;
    for (i, d) in report.deviations.iter().enumerate() {
        let side = |v: &VenuePrice| {
            [
                v.chain_name.clone(),
                v.dex.clone(),
                (v.fee / 100).to_string(),
                v.pair.clone(),
                v.pool.to_string(),
                usd_exact(v.price_usd),
                usd_cents(v.tvl_usd),
            ]
        };
        let mut record = vec![
            (i + 1).to_string(),
            d.low.asset_label.clone(),
            d.kind.as_str().to_string(),
            spread_pct(d.spread_bp100),
            d.suspect.to_string(),
        ];
        record.extend(side(&d.low));
        record.extend(side(&d.high));
        record.push(d.low.block.to_string());
        record.push(d.high.block.to_string());
        w.write_record(&record)?;
    }
    w.flush()?;
    Ok(())
}

/// The JSON document of contracts/output.md; decimal values are strings.
pub fn write_json(report: &ScanReport, mut out: impl Write) -> anyhow::Result<()> {
    let venue = |v: &VenuePrice| {
        json!({
            "asset": v.asset_label,
            "chain": v.chain_key,
            "dex": v.dex,
            "fee_bps": v.fee / 100,
            "pair": v.pair,
            "pool": v.pool.to_string(),
            "price_usd": usd_exact(v.price_usd),
            "tvl_usd": usd_cents(v.tvl_usd),
            "block": v.block,
        })
    };
    let s = &report.settings;
    let doc = json!({
        "started_at": utc(report.started_at),
        "finished_at": utc(report.finished_at),
        "settings": {
            "min_tvl_usd": s.min_tvl_usd,
            "min_spread_bps": s.min_spread_bps,
            "suspect_spread_bps": s.suspect_spread_bps,
            "top": s.top,
            "chains": report.chains.iter().map(|c| &c.key).collect::<Vec<_>>(),
        },
        "token_lists": report.token_lists.iter()
            .map(|(name, version)| json!({ "name": name, "version": version }))
            .collect::<Vec<_>>(),
        "chains": report.chains.iter().map(|c| {
            let (status, reason) = match &c.status {
                ChainStatus::Ok => ("ok", None),
                ChainStatus::Skipped(r) => ("skipped", Some(r)),
            };
            json!({
                "key": c.key,
                "name": c.name,
                "status": status,
                "reason": reason,
                "block": c.block,
                "coverage": {
                    "tokens": c.tokens,
                    "candidates": c.candidates,
                    "pools_found": c.pools_found,
                    "pools_read": c.pools_read,
                    "assets_priced": c.assets_priced,
                    "dropped": c.dropped,
                    "read_retried": c.read_retried,
                },
            })
        }).collect::<Vec<_>>(),
        "skipped": report.skipped.iter()
            .map(|k| json!({ "item": k.item, "reason": k.reason }))
            .collect::<Vec<_>>(),
        "venue_prices": report.venue_prices.iter().map(venue).collect::<Vec<_>>(),
        "deviations": report.deviations.iter().enumerate().map(|(i, d)| json!({
            "rank": i + 1,
            "asset": d.low.asset_label,
            "type": d.kind.as_str(),
            "spread_pct": spread_pct(d.spread_bp100),
            "suspect": d.suspect,
            "low": venue(&d.low),
            "high": venue(&d.high),
        })).collect::<Vec<_>>(),
    });
    serde_json::to_writer_pretty(&mut out, &doc)?;
    writeln!(out)?;
    Ok(())
}

/// `<dir>/scan-YYYYMMDDTHHMMSSZ.csv` and `.json`, with `-2`, `-3`… appended until neither exists.
pub fn unique_paths(dir: &Path, started_at: Timestamp) -> (PathBuf, PathBuf) {
    let base = format!("scan-{}", started_at.strftime("%Y%m%dT%H%M%SZ"));
    (1..)
        .map(|n| {
            let stem = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            (
                dir.join(format!("{stem}.csv")),
                dir.join(format!("{stem}.json")),
            )
        })
        .find(|(csv, json)| !csv.exists() && !json.exists())
        .expect("an unused name exists")
}

/// USD ×10^18 → `"1.012000000000000000"` (exact, 18 decimals).
fn usd_exact(value: UsdPrice) -> String {
    let unit = one_usd();
    format!("{}.{:0>18}", value / unit, (value % unit).to_string())
}

/// USD ×10^18 → `"2000000.00"`, rounded half-up to cents, no separators.
fn usd_cents(value: UsdPrice) -> String {
    let cent = U256::from(10u8).pow(U256::from(16u8));
    let cents = (value + cent / U256::from(2u8)) / cent;
    let hundred = U256::from(100u8);
    format!("{}.{:0>2}", cents / hundred, (cents % hundred).to_string())
}

/// percent × 10^4 → `"1.2000"` (exact).
fn spread_pct(bp100: U256) -> String {
    let unit = U256::from(10_000u64);
    format!("{}.{:0>4}", bp100 / unit, (bp100 % unit).to_string())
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
            asset_token: crate::scan::valuation::test_token("X", 18),
            quote_token: crate::scan::valuation::test_token("USDC", 6),
            quote_usd: crate::price::one_usd(),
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
        ok.read_retried = true;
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
        assert!(cov.contains("read retried at a fresh block"), "{cov}");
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

    #[test]
    fn csv_columns_values_and_quoting() {
        let mut buf = Vec::new();
        write_csv(&sample_report(), &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "rank,asset,type,spread_pct,suspect,low_chain,low_dex,low_fee_bps,low_pair,low_pool,low_price_usd,low_tvl_usd,high_chain,high_dex,high_fee_bps,high_pair,high_pool,high_price_usd,high_tvl_usd,low_block,high_block"
        );
        let pool = Address::with_last_byte(1).to_string();
        assert_eq!(
            lines[1],
            format!(
                "1,\"FOO, Inc\",cross-chain,100.0000,true,Base,PancakeSwap v3,25,ARB/USDC,{pool},0.500000000000000000,60000.00,BNB Chain,PancakeSwap v3,25,ARB/USDC,{pool},1.000000000000000000,60000.00,100,100"
            )
        );
        assert_eq!(
            lines[2],
            format!(
                "2,ARB,cross-chain,1.2000,false,Arbitrum,Uniswap v3,5,ARB/USDC,{pool},1.000000000000000000,2000000.00,Ethereum,Uniswap v3,30,ARB/WETH,{pool},1.012000000000000000,400000.00,100,200"
            )
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn json_structure_with_decimal_strings() {
        let mut buf = Vec::new();
        write_json(&sample_report(), &mut buf).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v["started_at"], "2026-12-16T14:05:09Z");
        assert_eq!(v["finished_at"], "2026-12-16T14:06:40Z");
        assert_eq!(v["settings"]["min_tvl_usd"], 50000);
        assert_eq!(v["settings"]["min_spread_bps"], 100);
        assert_eq!(v["settings"]["suspect_spread_bps"], 5000);
        assert_eq!(v["settings"]["chains"][1], "bnb");
        assert_eq!(v["token_lists"][0]["name"], "Uniswap Labs Default");
        assert_eq!(v["token_lists"][0]["version"], "23.0.0");
        assert_eq!(v["chains"][0]["key"], "arbitrum");
        assert_eq!(v["chains"][0]["status"], "ok");
        assert_eq!(v["chains"][0]["block"], 412_345_678);
        assert_eq!(v["chains"][0]["coverage"]["candidates"], 812);
        assert_eq!(v["chains"][0]["coverage"]["read_retried"], true);
        assert_eq!(v["chains"][1]["coverage"]["read_retried"], false);
        assert_eq!(v["chains"][0]["coverage"]["dropped"]["call failed"], 3);
        assert_eq!(v["chains"][1]["status"], "skipped");
        assert_eq!(v["chains"][1]["reason"], "timeout");
        assert_eq!(v["skipped"][0]["reason"], "decimals 40 > 36");
        assert_eq!(v["venue_prices"].as_array().unwrap().len(), 2);
        let vp = &v["venue_prices"][1];
        assert_eq!(vp["chain"], "ethereum");
        assert_eq!(vp["dex"], "Uniswap v3");
        assert_eq!(vp["fee_bps"], 30);
        assert_eq!(vp["pair"], "ARB/WETH");
        assert_eq!(vp["price_usd"], "1.012000000000000000");
        assert_eq!(vp["tvl_usd"], "400000.00");
        let d = &v["deviations"][1];
        assert_eq!(d["rank"], 2);
        assert_eq!(d["asset"], "ARB");
        assert_eq!(d["type"], "cross-chain");
        assert_eq!(d["spread_pct"], "1.2000");
        assert_eq!(d["suspect"], false);
        assert_eq!(d["low"]["chain"], "arbitrum");
        assert_eq!(d["high"]["block"], 200);
    }

    #[test]
    fn unique_paths_never_reuse_a_name() {
        let dir = std::env::temp_dir().join(format!("dex-spread-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let t: Timestamp = "2026-12-16T14:05:09Z".parse().unwrap();
        let (csv, json) = unique_paths(&dir, t);
        assert_eq!(csv, dir.join("scan-20261216T140509Z.csv"));
        assert_eq!(json, dir.join("scan-20261216T140509Z.json"));
        std::fs::write(&json, "").unwrap();
        let (csv2, json2) = unique_paths(&dir, t);
        assert_eq!(csv2, dir.join("scan-20261216T140509Z-2.csv"));
        assert_eq!(json2, dir.join("scan-20261216T140509Z-2.json"));
        std::fs::write(&csv2, "").unwrap();
        assert_eq!(
            unique_paths(&dir, t).0,
            dir.join("scan-20261216T140509Z-3.csv")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
