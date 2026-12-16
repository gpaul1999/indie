//! Scan configuration (specs/002 data-model.md "Configuration").

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::config::{Token, Venue};

const DEFAULT_TOML: &str = include_str!("../../config/scan.toml");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanConfig {
    #[serde(default)]
    pub settings: ScanSettings,
    pub chains: BTreeMap<String, ScanChain>,
    pub venues: Vec<Venue>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScanSettings {
    /// Minimum pool TVL on both sides, whole USD.
    pub min_tvl_usd: u64,
    /// Minimum spread in basis points (50 = 0.5 %).
    pub min_spread_bps: u32,
    /// Spreads above this many basis points are flagged "suspect".
    pub suspect_spread_bps: u32,
    /// Rows shown in the terminal.
    pub top: usize,
    pub out_dir: PathBuf,
    /// Calls per multicall request.
    pub batch_size: usize,
    pub request_timeout_secs: u64,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            min_tvl_usd: 50_000,
            min_spread_bps: 50,
            suspect_spread_bps: 5_000,
            top: 30,
            out_dir: PathBuf::from("scans"),
            batch_size: 300,
            request_timeout_secs: 20,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanChain {
    pub name: String,
    pub chain_id: u64,
    pub rpc_url: String,
    pub wrapped_native: Token,
    pub stables: Vec<Token>,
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
            if let Some(url) = env(&format!("RPC_URL_{}", key.to_uppercase())) {
                chain.rpc_url = url;
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(c.settings.min_spread_bps, 50);
        assert_eq!(c.settings.top, 30);
    }

    #[test]
    fn settings_default_when_omitted() {
        let c = ScanConfig::from_toml("chains = {}\nvenues = []").unwrap();
        assert_eq!(c.settings.min_tvl_usd, 50_000);
        assert_eq!(c.settings.batch_size, 300);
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
}
