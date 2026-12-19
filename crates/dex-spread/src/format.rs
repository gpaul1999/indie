//! Display formatting (contracts/cli.md). Rounding is explicit round-half-up (data-model.md).

use alloy::primitives::U256;
use comfy_table::{Cell, Color, Table, presets::UTF8_FULL_CONDENSED};

use crate::price::UsdPrice;
use crate::spread::{Observation, summarize};

/// One asset with one row per venue, in config order.
pub struct AssetGroup {
    pub asset: String,
    pub rows: Vec<Row>,
}

pub struct Row {
    /// e.g. "Uniswap v3 · Arbitrum"
    pub venue: String,
    /// e.g. "WETH/USDC"
    pub pair: String,
    pub observation: Observation,
}

/// Header line, the table, then one summary line per asset (contracts/cli.md).
pub fn render(header: &str, groups: &[AssetGroup], color: bool) -> String {
    let mut table = Table::new();
    table.load_style(UTF8_FULL_CONDENSED);
    if color {
        table.enforce_styling();
    } else {
        table.force_no_tty();
    }
    table.set_header(["Asset", "Venue", "Token", "Price (USD)", "Status"]);

    let mut summaries = Vec::with_capacity(groups.len());
    for group in groups {
        let observations: Vec<&Observation> = group.rows.iter().map(|r| &r.observation).collect();
        let summary = summarize(&observations);
        // Mark extremes only when there is a real spread between two different venues.
        let marked = summary.spread_bp100.is_some();
        let cheapest = summary.min.filter(|_| marked).map(|(i, _)| i);
        let dearest = summary.max.filter(|_| marked).map(|(i, _)| i);

        for (i, row) in group.rows.iter().enumerate() {
            let (price, status) = match &row.observation {
                Observation::Fresh { price, .. } => (format_price(*price), String::new()),
                Observation::Unavailable { reason } => {
                    ("—".into(), format!("unavailable: {reason}"))
                }
                Observation::NoPool => ("—".into(), "no pool".into()),
                Observation::Pending => ("—".into(), "pending".into()),
            };
            let (status, fg) = if Some(i) == cheapest && cheapest != dearest {
                ("▼ cheapest".to_string(), Some(Color::Green))
            } else if Some(i) == dearest && cheapest != dearest {
                ("▲ most expensive".to_string(), Some(Color::Red))
            } else {
                (status, None)
            };
            let cells =
                [group.asset.as_str(), &row.venue, &row.pair, &price, &status].map(|text| {
                    let cell = Cell::new(text);
                    match fg {
                        Some(c) if color => cell.fg(c),
                        _ => cell,
                    }
                });
            table.add_row(cells);
        }

        let label = |i: usize| group.rows[i].venue.as_str();
        summaries.push(match (summary.min, summary.max) {
            (Some((lo_i, lo)), Some((hi_i, hi))) => format!(
                "{}  min {} ({})  max {} ({})  spread {}",
                group.asset,
                format_price(lo),
                label(lo_i),
                format_price(hi),
                label(hi_i),
                format_spread(summary.spread_bp100)
            ),
            _ => format!("{}  no prices", group.asset),
        });
    }
    format!("{header}\n{table}\n{}\n", summaries.join("\n"))
}

/// `UsdPrice` (×10^18) → `"3,000.00"`, rounded half-up to cents.
pub fn format_price(price: UsdPrice) -> String {
    let half_cent = U256::from(5u64) * U256::from(10u64).pow(U256::from(15u8));
    let cents = (price + half_cent) / U256::from(10u64).pow(U256::from(16u8));
    let hundred = U256::from(100u8);
    format!(
        "{}.{:02}",
        group_thousands(&(cents / hundred).to_string()),
        cents % hundred
    )
}

/// percent × 10^4 → `"0.50%"`, rounded half-up to 2 decimals; `None` → `"n/a"`.
pub fn format_spread(spread_bp100: Option<U256>) -> String {
    let Some(bp100) = spread_bp100 else {
        return "n/a".to_string();
    };
    let hundredths = (bp100 + U256::from(50u8)) / U256::from(100u8);
    let hundred = U256::from(100u8);
    format!("{}.{:02}%", hundredths / hundred, hundredths % hundred)
}

/// First line of `text`, cut to `max_chars` characters with `…` (error reasons in tables and logs).
pub fn first_line(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

pub(crate) fn group_thousands(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `milli` thousandths of a dollar as UsdPrice.
    fn usd_milli(milli: u64) -> UsdPrice {
        U256::from(milli) * U256::from(10u64).pow(U256::from(15u8))
    }

    #[test]
    fn price_rounds_half_up_to_cents() {
        assert_eq!(format_price(usd_milli(3_000_004)), "3,000.00");
        assert_eq!(format_price(usd_milli(3_000_005)), "3,000.01");
        assert_eq!(format_price(usd_milli(500)), "0.50");
        assert_eq!(format_price(usd_milli(999_999_995)), "1,000,000.00");
        assert_eq!(format_price(U256::ZERO), "0.00");
    }

    fn group(asset: &str, rows: Vec<(&str, Observation)>) -> AssetGroup {
        AssetGroup {
            asset: asset.to_string(),
            rows: rows
                .into_iter()
                .map(|(venue, observation)| Row {
                    venue: venue.to_string(),
                    pair: format!("W{asset}/USDC"),
                    observation,
                })
                .collect(),
        }
    }

    fn fresh_milli(milli: u64) -> Observation {
        Observation::Fresh {
            price: usd_milli(milli),
            at: std::time::Instant::now(),
        }
    }

    #[test]
    fn render_marks_extremes_failures_and_summary() {
        let eth = group(
            "ETH",
            vec![
                ("Uniswap v3 · Arbitrum", fresh_milli(3_000_000)),
                ("Uniswap v3 · Base", fresh_milli(3_015_000)),
                (
                    "Uniswap v3 · Ethereum",
                    Observation::Unavailable {
                        reason: "timeout".into(),
                    },
                ),
                ("PancakeSwap v3 · BNB Chain", Observation::NoPool),
            ],
        );
        let btc = group("BTC", vec![("Uniswap v3 · Base", fresh_milli(100_000_000))]);
        let out = render("Updated 12:00:00 UTC", &[eth, btc], false);

        assert!(out.starts_with("Updated 12:00:00 UTC\n"));
        let line = |needle: &str| {
            out.lines()
                .find(|l| l.contains(needle))
                .unwrap()
                .to_string()
        };
        assert!(line("Arbitrum").contains("3,000.00") && line("Arbitrum").contains("▼ cheapest"));
        assert!(line("3,015.00").contains("▲ most expensive"));
        assert!(line("Ethereum").contains("unavailable: timeout"));
        assert!(line("BNB Chain").contains("no pool"));
        assert!(out.contains(
            "ETH  min 3,000.00 (Uniswap v3 · Arbitrum)  max 3,015.00 (Uniswap v3 · Base)  spread 0.50%"
        ));
        // A single fresh price: no cheapest/most-expensive marker, spread n/a.
        assert!(!line("100,000.00").contains("cheapest"));
        assert!(out.contains("BTC  min 100,000.00 (Uniswap v3 · Base)  max 100,000.00 (Uniswap v3 · Base)  spread n/a"));
        // No ANSI colour codes when colour is off.
        assert!(!out.contains('\x1b'));
    }

    #[test]
    fn render_asset_without_prices() {
        let g = group("ETH", vec![("Uniswap v3 · Base", Observation::NoPool)]);
        assert!(render("h", &[g], false).contains("ETH  no prices"));
    }

    #[test]
    fn spread_formats_percent() {
        assert_eq!(format_spread(Some(U256::from(5000u64))), "0.50%");
        assert_eq!(format_spread(Some(U256::from(49u64))), "0.00%");
        assert_eq!(format_spread(Some(U256::from(50u64))), "0.01%");
        assert_eq!(format_spread(Some(U256::from(1_234_567u64))), "123.46%");
        assert_eq!(format_spread(None), "n/a");
    }

    #[test]
    fn first_line_cuts_lines_and_length() {
        assert_eq!(first_line("short", 60), "short");
        assert_eq!(first_line("one\ntwo", 60), "one");
        assert_eq!(first_line("abcdef", 3), "abc…");
        assert_eq!(first_line("ééééé", 4), "éééé…");
        assert_eq!(first_line("", 5), "");
    }
}
