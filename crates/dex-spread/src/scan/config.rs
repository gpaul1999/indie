//! Scan configuration (specs/002 data-model.md "Configuration").

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use alloy::primitives::Address;
use serde::Deserialize;

use crate::cex::Exchange;
use crate::config::{Token, Venue};

const DEFAULT_TOML: &str = include_str!("../../config/scan.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanConfig {
    #[serde(default)]
    pub settings: ScanSettings,
    pub chains: BTreeMap<String, ScanChain>,
    pub venues: Vec<Venue>,
    /// `watch` automatic trading (specs/005); off unless set.
    #[serde(default)]
    pub execution: ExecutionSettings,
    /// `watch` CEX prices, CEX route and DEX↔CEX opportunities (specs/006).
    #[serde(default)]
    pub cex: CexSettings,
}

/// specs/006 spec.md "Defaults chosen" D1–D10.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CexSettings {
    /// Exchanges read; `[]` turns the feature off.
    pub enabled: Vec<Exchange>,
    /// A CEX pair with less 24 h volume (quote side, whole USD) is ignored.
    pub min_volume_usd: u64,
    /// Spot taker fee, basis points.
    pub taker_fee_bps: u32,
    /// Order books read per exchange per cycle (candidates only).
    pub max_depth_calls: usize,
    /// Seconds between refreshes of coin/network data.
    pub refresh_secs: u64,
    /// Per exchange: network name as the exchange writes it → chain key. An exchange without a table
    /// uses `Exchange::default_networks`.
    pub networks: BTreeMap<Exchange, BTreeMap<String, String>>,
}

impl Default for CexSettings {
    fn default() -> Self {
        Self {
            enabled: Exchange::ALL.to_vec(),
            min_volume_usd: 50_000,
            taker_fee_bps: 10,
            max_depth_calls: 30,
            refresh_secs: 3_600,
            networks: BTreeMap::new(),
        }
    }
}

impl CexSettings {
    /// Network name → chain key for `exchange`: its scan.toml table, else the built-in defaults.
    pub fn network_table(&self, exchange: Exchange) -> BTreeMap<String, String> {
        self.networks.get(&exchange).cloned().unwrap_or_else(|| {
            exchange
                .default_networks()
                .iter()
                .map(|(n, c)| (n.to_string(), c.to_string()))
                .collect()
        })
    }
}

/// specs/005 spec.md "Defaults chosen" D1–D13.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ExecutionSettings {
    pub mode: ExecutionMode,
    /// Largest trade, whole USD.
    pub max_trade_usd: u64,
    /// Net profit every trade must keep at the worst accepted prices, whole USD.
    pub min_profit_usd: u64,
    /// Native coin (USD worth) never wrapped, kept for gas.
    pub gas_reserve_usd: u64,
    /// Realized losses in 24 h at which execution pauses, whole USD.
    pub max_daily_loss_usd: u64,
    /// After a failed or abandoned trade, the asset is skipped this long.
    pub cooldown_secs: u64,
    /// Ask flow: seconds to wait for "Bán ngay"/"Giữ" before selling back.
    pub ask_timeout_secs: u64,
    /// Sell-back accepts at most this many bps below a fresh quote.
    pub sell_back_slippage_bps: u32,
    /// Bridge taking longer than this is reported (polling continues).
    pub bridge_timeout_secs: u64,
    /// The only bridge contract approved or called (FR-504, FR-506): LI.FI's Diamond.
    pub lifi_diamond: Address,
}

impl Default for ExecutionSettings {
    fn default() -> Self {
        Self {
            mode: ExecutionMode::Off,
            max_trade_usd: 1_000,
            min_profit_usd: 1,
            gas_reserve_usd: 10,
            max_daily_loss_usd: 50,
            cooldown_secs: 3_600,
            ask_timeout_secs: 300,
            sell_back_slippage_bps: 100,
            bridge_timeout_secs: 1_800,
            lifi_diamond: crate::fees::LIFI_DIAMOND,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// No execution (the default).
    #[default]
    Off,
    /// Every check runs, the planned transactions are reported, nothing is signed.
    DryRun,
    /// Transactions are signed and sent (needs `WALLET_PRIVATE_KEY`).
    Live,
}

impl ExecutionMode {
    /// As written in scan.toml.
    pub fn name(self) -> &'static str {
        match self {
            ExecutionMode::Off => "off",
            ExecutionMode::DryRun => "dry_run",
            ExecutionMode::Live => "live",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScanSettings {
    /// Minimum pool TVL on both sides, whole USD.
    pub min_tvl_usd: u64,
    /// Minimum spread in basis points (100 = 1 %).
    pub min_spread_bps: u32,
    /// Spreads above this many basis points are flagged "suspect".
    pub suspect_spread_bps: u32,
    /// Rows shown in the terminal.
    pub top: usize,
    pub out_dir: PathBuf,
    /// Calls per multicall request.
    pub batch_size: usize,
    pub request_timeout_secs: u64,
    /// Delay before each multicall request, to spread load on free public RPCs over the
    /// watch_interval_secs budget instead of bursting.
    pub request_gap_ms: u64,
    /// `watch`: seconds from the start of one scan to the start of the next.
    pub watch_interval_secs: u64,
    /// `watch` profit estimate: trade sizes (whole USD, increasing) tried per deviation (specs/004).
    pub trade_sizes_usd: Vec<u64>,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            min_tvl_usd: 50_000,
            min_spread_bps: 300,
            suspect_spread_bps: 5_000,
            top: 30,
            out_dir: PathBuf::from("scans"),
            batch_size: 250,
            request_timeout_secs: 20,
            request_gap_ms: 300,
            watch_interval_secs: 600,
            trade_sizes_usd: vec![10, 20, 50, 100, 200, 500, 1_000],
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanChain {
    pub name: String,
    pub chain_id: u64,
    pub rpc_url: String,
    pub wrapped_native: Token,
    pub stables: Vec<Token>,
    /// How this L2 charges for posting transaction data to L1 (none on an L1). specs/004 research R3.
    #[serde(default)]
    pub l1_fee: Option<L1Fee>,
    /// Where signed transactions are sent instead of `rpc_url` (e.g. Flashbots Protect), specs/005 D7.
    #[serde(default)]
    pub send_rpc_url: Option<String>,
    /// Block explorer base URL for transaction links, e.g. `https://basescan.org`.
    #[serde(default)]
    pub explorer: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum L1Fee {
    /// OP-stack `GasPriceOracle.getL1Fee` (Base, Optimism).
    OpStack,
    /// Arbitrum `NodeInterface.gasEstimateL1Component`.
    Arbitrum,
}

impl ScanConfig {
    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    pub fn default_config() -> Self {
        Self::from_toml(DEFAULT_TOML).expect("built-in config/scan.toml must parse")
    }

    /// Replace each chain's `rpc_url` with `RPC_URL_<CHAIN KEY UPPERCASED>` when that variable is set.
    pub fn apply_rpc_overrides(&mut self, env: impl Fn(&str) -> Option<String>) {
        for (key, chain) in &mut self.chains {
            if let Some(url) = env(&crate::config::rpc_env_var(key)) {
                chain.rpc_url = url;
            }
        }
    }
}

/// CLI options of `dex-spread scan` that override the config (contracts/cli-scan.md).
#[derive(Debug, Default, clap::Args)]
pub struct ScanArgs {
    /// Scan config TOML [default: built-in config/scan.toml]
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Token list JSON (Token Lists format); repeatable; replaces the built-in lists
    #[arg(long = "token-list", value_name = "PATH")]
    pub token_list: Vec<PathBuf>,
    /// Scan only these chain keys, comma-separated (e.g. ethereum,base)
    #[arg(long, value_delimiter = ',', value_name = "KEYS")]
    pub chains: Vec<String>,
    /// Minimum pool TVL in whole USD on both sides [default: 50000]
    #[arg(long, value_name = "USD")]
    pub min_tvl_usd: Option<u64>,
    /// Minimum spread in basis points, 100 = 1 % [default: 300]
    #[arg(long, value_name = "BPS")]
    pub min_spread_bps: Option<u32>,
    /// Rows shown in the terminal; files always contain all rows [default: 30]
    #[arg(long, value_name = "N")]
    pub top: Option<usize>,
    /// Output folder, created if missing [default: scans]
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
}

/// A config or option error naming the offending entry, e.g. `chains.polygon.stables[1].address`.
#[derive(Debug, PartialEq)]
pub struct ScanConfigError {
    pub path: String,
    pub message: String,
}

impl fmt::Display for ScanConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for ScanConfigError {}

fn error(path: &str, message: &str) -> ScanConfigError {
    ScanConfigError {
        path: path.into(),
        message: message.into(),
    }
}

fn check(ok: bool, path: &str, message: &str) -> Result<(), ScanConfigError> {
    if ok {
        Ok(())
    } else {
        Err(error(path, message))
    }
}

impl ScanConfig {
    /// Check the rules of data-model.md (ScanSettings, ScanChain, ScanVenue); the first violation is returned.
    pub fn validate(&self) -> Result<(), ScanConfigError> {
        let s = &self.settings;
        check(
            s.min_spread_bps >= 1,
            "settings.min_spread_bps",
            "must be ≥ 1",
        )?;
        check(
            s.suspect_spread_bps > s.min_spread_bps,
            "settings.suspect_spread_bps",
            "must be greater than min_spread_bps",
        )?;
        check(s.top >= 1, "settings.top", "must be ≥ 1")?;
        check(
            (1..=1000).contains(&s.batch_size),
            "settings.batch_size",
            "must be between 1 and 1000",
        )?;
        check(
            s.request_timeout_secs >= 1,
            "settings.request_timeout_secs",
            "must be ≥ 1",
        )?;
        check(
            !s.out_dir.as_os_str().is_empty(),
            "settings.out_dir",
            "must not be empty",
        )?;
        check(
            s.watch_interval_secs >= 60,
            "settings.watch_interval_secs",
            "must be ≥ 60",
        )?;
        check(
            !s.trade_sizes_usd.is_empty()
                && s.trade_sizes_usd[0] > 0
                && s.trade_sizes_usd.windows(2).all(|w| w[0] < w[1]),
            "settings.trade_sizes_usd",
            "must be non-empty, > 0 and strictly increasing",
        )?;

        check(
            !self.chains.is_empty(),
            "chains",
            "at least one chain is required",
        )?;
        let mut ids: BTreeMap<u64, &str> = BTreeMap::new();
        for (key, c) in &self.chains {
            let path = |field: &str| format!("chains.{key}.{field}");
            check(
                !c.name.trim().is_empty(),
                &path("name"),
                "must not be empty",
            )?;
            check(c.chain_id > 0, &path("chain_id"), "must be > 0")?;
            if let Some(other) = ids.insert(c.chain_id, key) {
                return Err(error(
                    &path("chain_id"),
                    &format!("{} is also used by chains.{other}", c.chain_id),
                ));
            }
            check(
                !c.wrapped_native.address.is_zero(),
                &path("wrapped_native.address"),
                "must not be zero",
            )?;
            check(
                !c.stables.is_empty(),
                &path("stables"),
                "at least one stablecoin is required",
            )?;
            for (i, t) in c.stables.iter().enumerate() {
                let p = path(&format!("stables[{i}].address"));
                check(!t.address.is_zero(), &p, "must not be zero")?;
                check(
                    t.address != c.wrapped_native.address,
                    &p,
                    "must differ from wrapped_native",
                )?;
            }
        }
        for (i, v) in self.venues.iter().enumerate() {
            let path = |field: &str| format!("venues[{i}].{field}");
            check(
                !v.name.trim().is_empty(),
                &path("name"),
                "must not be empty",
            )?;
            check(
                self.chains.contains_key(&v.chain),
                &path("chain"),
                &format!("unknown chain {:?}", v.chain),
            )?;
            check(!v.factory.is_zero(), &path("factory"), "must not be zero")?;
            check(
                v.quoter.is_none_or(|q| !q.is_zero()),
                &path("quoter"),
                "must not be zero",
            )?;
            check(
                v.router.is_none_or(|r| !r.is_zero()),
                &path("router"),
                "must not be zero",
            )?;
        }
        let e = &self.execution;
        check(
            e.max_trade_usd >= 1,
            "execution.max_trade_usd",
            "must be ≥ 1",
        )?;
        check(
            e.min_profit_usd >= 1,
            "execution.min_profit_usd",
            "must be ≥ 1",
        )?;
        check(
            (1..=1000).contains(&e.sell_back_slippage_bps),
            "execution.sell_back_slippage_bps",
            "must be between 1 and 1000",
        )?;
        check(
            e.ask_timeout_secs >= 1,
            "execution.ask_timeout_secs",
            "must be ≥ 1",
        )?;
        check(
            e.bridge_timeout_secs >= 60,
            "execution.bridge_timeout_secs",
            "must be ≥ 60",
        )?;
        let x = &self.cex;
        check(
            x.taker_fee_bps <= 1_000,
            "cex.taker_fee_bps",
            "must be ≤ 1000 (10 %)",
        )?;
        check(x.refresh_secs >= 60, "cex.refresh_secs", "must be ≥ 60")?;
        check(x.max_depth_calls >= 1, "cex.max_depth_calls", "must be ≥ 1")?;
        for (exchange, table) in &x.networks {
            for (network, chain) in table {
                check(
                    self.chains.contains_key(chain),
                    &format!("cex.networks.{}.{network}", exchange.key()),
                    &format!("unknown chain \"{chain}\""),
                )?;
            }
        }
        Ok(())
    }

    /// Apply CLI overrides; `--chains` keeps only those chains and their venues.
    pub fn apply_overrides(&mut self, args: &ScanArgs) -> Result<(), ScanConfigError> {
        let s = &mut self.settings;
        if let Some(v) = args.min_tvl_usd {
            s.min_tvl_usd = v;
        }
        if let Some(v) = args.min_spread_bps {
            s.min_spread_bps = v;
        }
        if let Some(v) = args.top {
            s.top = v;
        }
        if let Some(v) = &args.out {
            s.out_dir = v.clone();
        }
        if !args.chains.is_empty() {
            if let Some(unknown) = args.chains.iter().find(|k| !self.chains.contains_key(*k)) {
                let known: Vec<&str> = self.chains.keys().map(String::as_str).collect();
                return Err(error(
                    "--chains",
                    &format!(
                        "unknown chain key {unknown:?} (known: {})",
                        known.join(", ")
                    ),
                ));
            }
            self.chains.retain(|k, _| args.chains.contains(k));
            self.venues.retain(|v| args.chains.contains(&v.chain));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloy::primitives::Address;

    use super::*;
    use crate::config::DexKind;

    #[test]
    fn default_scan_config_parses() {
        let c = ScanConfig::default_config();
        assert_eq!(c.chains.len(), 7);
        assert_eq!(c.venues.len(), 11);
        assert!(c.chains["bnb"].stables.iter().all(|s| s.decimals == 18));
        assert_eq!(c.chains["polygon"].chain_id, 137);
        let pancake = c
            .venues
            .iter()
            .filter(|v| v.kind == DexKind::PancakeV3)
            .count();
        assert_eq!(pancake, 4);
        assert_eq!(c.settings.min_spread_bps, 300);
        assert_eq!(c.settings.top, 30);
        assert!(c.venues.iter().all(|v| v.quoter.is_some()));
        let uni_eth = c
            .venues
            .iter()
            .find(|v| v.chain == "ethereum" && v.kind == DexKind::UniswapV3)
            .unwrap();
        assert_eq!(
            uni_eth.quoter.unwrap().to_string(),
            "0x61fFE014bA17989E743c5F6cB21bF9697530B21e"
        );
        assert_eq!(c.chains["arbitrum"].l1_fee, Some(L1Fee::Arbitrum));
        assert_eq!(c.chains["base"].l1_fee, Some(L1Fee::OpStack));
        assert_eq!(c.chains["optimism"].l1_fee, Some(L1Fee::OpStack));
        assert_eq!(c.chains["ethereum"].l1_fee, None);
        assert_eq!(
            c.settings.trade_sizes_usd,
            [10, 20, 50, 100, 200, 500, 1_000]
        );
        // specs/005: routers (research R1), Flashbots Protect on Ethereum only, explorers for tx links.
        assert!(c.venues.iter().all(|v| v.router.is_some()));
        let uni_base = c
            .venues
            .iter()
            .find(|v| v.chain == "base" && v.kind == DexKind::UniswapV3)
            .unwrap();
        assert_eq!(
            uni_base.router.unwrap().to_string(),
            "0x2626664c2603336E57B271c5C0b26F421741e481"
        );
        assert_eq!(
            c.chains["ethereum"].send_rpc_url.as_deref(),
            Some("https://rpc.flashbots.net")
        );
        assert_eq!(c.chains["base"].send_rpc_url, None);
        assert!(c.chains.values().all(|c| c.explorer.is_some()));
        assert_eq!(c.execution.mode, ExecutionMode::Off);
        assert_eq!(c.execution.max_trade_usd, 1_000);
    }

    #[test]
    fn settings_default_when_omitted() {
        let c = ScanConfig::from_toml("chains = {}\nvenues = []").unwrap();
        assert_eq!(c.settings.min_tvl_usd, 50_000);
        assert_eq!(c.settings.batch_size, 250);
        assert_eq!(c.settings.watch_interval_secs, 600);
        assert_eq!(c.settings.trade_sizes_usd.len(), 7);
        let e = &c.execution;
        assert_eq!(e.mode, ExecutionMode::Off);
        assert_eq!(
            (
                e.max_trade_usd,
                e.min_profit_usd,
                e.gas_reserve_usd,
                e.max_daily_loss_usd
            ),
            (1_000, 1, 10, 50)
        );
        assert_eq!(
            (e.cooldown_secs, e.ask_timeout_secs, e.bridge_timeout_secs),
            (3_600, 300, 1_800)
        );
        assert_eq!(e.sell_back_slippage_bps, 100);
    }

    #[test]
    fn execution_mode_parses() {
        let c = ScanConfig::from_toml("chains = {}\nvenues = []\n[execution]\nmode = \"live\"")
            .unwrap();
        assert_eq!(c.execution.mode, ExecutionMode::Live);
        let c = ScanConfig::from_toml("chains = {}\nvenues = []\n[execution]\nmode = \"dry_run\"")
            .unwrap();
        assert_eq!(c.execution.mode, ExecutionMode::DryRun);
        assert!(
            ScanConfig::from_toml("chains = {}\nvenues = []\n[execution]\nmode = \"yolo\"")
                .is_err()
        );
        assert!(
            ScanConfig::from_toml("chains = {}\nvenues = []\n[execution]\nmax_trade = 1").is_err()
        );
    }

    #[test]
    fn cex_settings_default_and_parse() {
        let c = ScanConfig::from_toml("chains = {}\nvenues = []").unwrap();
        assert_eq!(c.cex.enabled, Exchange::ALL);
        assert_eq!(
            (
                c.cex.min_volume_usd,
                c.cex.taker_fee_bps,
                c.cex.max_depth_calls,
                c.cex.refresh_secs
            ),
            (50_000, 10, 30, 3_600)
        );
        assert_eq!(
            c.cex.network_table(Exchange::Binance)["BSC"],
            "bnb",
            "built-in table"
        );
        let c = ScanConfig::from_toml(
            "chains = {}\nvenues = []\n[cex]\nenabled = [\"kucoin\"]\n[cex.networks.kucoin]\nbep20 = \"bnb\"",
        )
        .unwrap();
        assert_eq!(c.cex.enabled, [Exchange::Kucoin]);
        let table = c.cex.network_table(Exchange::Kucoin);
        assert_eq!(
            table.len(),
            1,
            "a scan.toml table replaces the built-in one"
        );
        assert_eq!(table["bep20"], "bnb");
        assert!(
            ScanConfig::from_toml("chains = {}\nvenues = []\n[cex]\nenabled = [\"ftx\"]").is_err()
        );
    }

    #[test]
    fn cex_rules() {
        assert_eq!(
            err_path(|c| c.cex.taker_fee_bps = 1_001),
            "cex.taker_fee_bps"
        );
        assert_eq!(err_path(|c| c.cex.refresh_secs = 59), "cex.refresh_secs");
        assert_eq!(
            err_path(|c| c.cex.max_depth_calls = 0),
            "cex.max_depth_calls"
        );
        assert_eq!(
            err_path(|c| {
                c.cex.networks.insert(
                    Exchange::Gate,
                    [("BSC".to_string(), "bsc".to_string())].into(),
                );
            }),
            "cex.networks.gate.BSC"
        );
    }

    #[test]
    fn execution_rules() {
        assert_eq!(
            err_path(|c| c.execution.max_trade_usd = 0),
            "execution.max_trade_usd"
        );
        assert_eq!(
            err_path(|c| c.execution.min_profit_usd = 0),
            "execution.min_profit_usd"
        );
        for bad in [0, 1_001] {
            assert_eq!(
                err_path(|c| c.execution.sell_back_slippage_bps = bad),
                "execution.sell_back_slippage_bps"
            );
        }
        assert_eq!(
            err_path(|c| c.execution.ask_timeout_secs = 0),
            "execution.ask_timeout_secs"
        );
        assert_eq!(
            err_path(|c| c.execution.bridge_timeout_secs = 59),
            "execution.bridge_timeout_secs"
        );
    }

    #[test]
    fn lifi_diamond_comes_from_config() {
        let c = ScanConfig::from_toml("chains = {}\nvenues = []\n[execution]\nmode = \"live\"")
            .unwrap();
        assert_eq!(c.execution.lifi_diamond, crate::fees::LIFI_DIAMOND);
        let c = ScanConfig::from_toml(
            "chains = {}\nvenues = []\n[execution]\nlifi_diamond = \"0x0000000000000000000000000000000000000007\"",
        )
        .unwrap();
        assert_eq!(c.execution.lifi_diamond, Address::with_last_byte(7));
        assert_eq!(
            ScanConfig::default_config().execution.lifi_diamond,
            crate::fees::LIFI_DIAMOND
        );
    }

    #[test]
    fn rpc_override_replaces_only_matching_chain() {
        let mut c = ScanConfig::default_config();
        let eth = c.chains["ethereum"].rpc_url.clone();
        c.apply_rpc_overrides(|k| {
            (k == "RPC_URL_POLYGON").then(|| "http://localhost:1".to_string())
        });
        assert_eq!(c.chains["polygon"].rpc_url, "http://localhost:1");
        assert_eq!(c.chains["ethereum"].rpc_url, eth);
    }

    fn err_path(mutate: impl FnOnce(&mut ScanConfig)) -> String {
        let mut c = ScanConfig::default_config();
        mutate(&mut c);
        c.validate().expect_err("should be invalid").path
    }

    #[test]
    fn default_config_is_valid() {
        assert_eq!(ScanConfig::default_config().validate(), Ok(()));
    }

    #[test]
    fn settings_rules() {
        assert_eq!(
            err_path(|c| c.settings.min_spread_bps = 0),
            "settings.min_spread_bps"
        );
        assert_eq!(
            err_path(|c| c.settings.suspect_spread_bps = 50),
            "settings.suspect_spread_bps"
        );
        assert_eq!(err_path(|c| c.settings.top = 0), "settings.top");
        assert_eq!(
            err_path(|c| c.settings.batch_size = 0),
            "settings.batch_size"
        );
        assert_eq!(
            err_path(|c| c.settings.batch_size = 1001),
            "settings.batch_size"
        );
        assert_eq!(
            err_path(|c| c.settings.request_timeout_secs = 0),
            "settings.request_timeout_secs"
        );
        assert_eq!(
            err_path(|c| c.settings.out_dir = PathBuf::new()),
            "settings.out_dir"
        );
        assert_eq!(
            err_path(|c| c.settings.watch_interval_secs = 59),
            "settings.watch_interval_secs"
        );
        for bad in [vec![], vec![0, 100], vec![100, 100], vec![500, 100]] {
            assert_eq!(
                err_path(|c| c.settings.trade_sizes_usd = bad),
                "settings.trade_sizes_usd"
            );
        }
        // min_tvl_usd is a u64: every value, including 0, is valid.
        let mut c = ScanConfig::default_config();
        c.settings.min_tvl_usd = 0;
        assert_eq!(c.validate(), Ok(()));
    }

    #[test]
    fn chain_rules() {
        assert_eq!(
            err_path(|c| c.chains.get_mut("base").unwrap().name.clear()),
            "chains.base.name"
        );
        assert_eq!(
            err_path(|c| c.chains.get_mut("base").unwrap().chain_id = 0),
            "chains.base.chain_id"
        );
        assert_eq!(
            err_path(|c| c.chains.get_mut("polygon").unwrap().chain_id = 1),
            "chains.polygon.chain_id"
        );
        assert_eq!(
            err_path(|c| c.chains.get_mut("base").unwrap().wrapped_native.address = Address::ZERO),
            "chains.base.wrapped_native.address"
        );
        assert_eq!(
            err_path(|c| c.chains.get_mut("base").unwrap().stables.clear()),
            "chains.base.stables"
        );
        assert_eq!(
            err_path(|c| {
                let b = c.chains.get_mut("base").unwrap();
                b.stables[0].address = b.wrapped_native.address;
            }),
            "chains.base.stables[0].address"
        );
        assert_eq!(
            err_path(|c| c.chains.get_mut("polygon").unwrap().stables[1].address = Address::ZERO),
            "chains.polygon.stables[1].address"
        );
        assert_eq!(err_path(|c| c.chains.clear()), "chains");
    }

    #[test]
    fn venue_rules() {
        assert_eq!(err_path(|c| c.venues[2].name.clear()), "venues[2].name");
        assert_eq!(
            err_path(|c| c.venues[2].chain = "solana".into()),
            "venues[2].chain"
        );
        assert_eq!(
            err_path(|c| c.venues[2].factory = Address::ZERO),
            "venues[2].factory"
        );
        let bad_kind = DEFAULT_TOML.replacen("kind = \"uniswap_v3\"", "kind = \"curve\"", 1);
        assert!(ScanConfig::from_toml(&bad_kind).is_err());
        assert_eq!(
            err_path(|c| c.venues[2].quoter = Some(Address::ZERO)),
            "venues[2].quoter"
        );
        assert_eq!(
            err_path(|c| c.venues[2].router = Some(Address::ZERO)),
            "venues[2].router"
        );
        // A venue without a quoter is valid: its deviations just get no profit estimate.
        let mut c = ScanConfig::default_config();
        c.venues[2].quoter = None;
        assert_eq!(c.validate(), Ok(()));
        let bad_l1 = DEFAULT_TOML.replacen("l1_fee = \"arbitrum\"", "l1_fee = \"zk\"", 1);
        assert!(ScanConfig::from_toml(&bad_l1).is_err());
    }

    #[test]
    fn unknown_keys_rejected() {
        assert!(ScanConfig::from_toml(&format!("{DEFAULT_TOML}\nfoo = 1")).is_err());
        let typo = DEFAULT_TOML.replacen("min_tvl_usd", "min_tvl", 1);
        assert!(ScanConfig::from_toml(&typo).is_err());
    }

    #[test]
    fn cli_overrides() {
        let mut c = ScanConfig::default_config();
        let args = ScanArgs {
            min_tvl_usd: Some(1_000),
            min_spread_bps: Some(10),
            top: Some(5),
            out: Some(PathBuf::from("/tmp/x")),
            chains: vec!["base".into(), "arbitrum".into()],
            ..ScanArgs::default()
        };
        c.apply_overrides(&args).unwrap();
        assert_eq!(c.settings.min_tvl_usd, 1_000);
        assert_eq!(c.settings.min_spread_bps, 10);
        assert_eq!(c.settings.top, 5);
        assert_eq!(c.settings.out_dir, PathBuf::from("/tmp/x"));
        assert_eq!(c.chains.keys().collect::<Vec<_>>(), ["arbitrum", "base"]);
        assert!(
            c.venues
                .iter()
                .all(|v| v.chain == "base" || v.chain == "arbitrum")
        );
        assert_eq!(c.venues.len(), 4);
        assert_eq!(c.validate(), Ok(()));

        let mut c = ScanConfig::default_config();
        let err = c
            .apply_overrides(&ScanArgs {
                chains: vec!["solana".into()],
                ..ScanArgs::default()
            })
            .unwrap_err();
        assert_eq!(err.path, "--chains");
        assert!(err.message.contains("solana"));

        // Overrides follow the same rules.
        let mut c = ScanConfig::default_config();
        c.apply_overrides(&ScanArgs {
            top: Some(0),
            ..ScanArgs::default()
        })
        .unwrap();
        assert_eq!(c.validate().unwrap_err().path, "settings.top");
        // No options → unchanged.
        let mut c = ScanConfig::default_config();
        c.apply_overrides(&ScanArgs::default()).unwrap();
        assert_eq!(c.chains.len(), 7);
        assert_eq!(c.settings.top, 30);
    }
}
