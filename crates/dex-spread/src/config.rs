//! Configuration types (data-model.md "Configuration entities").

use std::collections::BTreeMap;

use alloy::primitives::Address;
use serde::Deserialize;

const DEFAULT_TOML: &str = include_str!("../config/default.toml");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub settings: Settings,
    pub chains: BTreeMap<String, Chain>,
    pub venues: Vec<Venue>,
    /// asset key (e.g. "ETH") → chain key → token on that chain.
    pub assets: BTreeMap<String, BTreeMap<String, Token>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "default_interval_secs")]
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by watch mode (User Story 2)")
    )]
    pub interval_secs: u64,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval_secs: default_interval_secs(),
            timeout_secs: default_timeout_secs(),
        }
    }
}

fn default_interval_secs() -> u64 {
    5
}

fn default_timeout_secs() -> u64 {
    3
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chain {
    pub name: String,
    #[expect(dead_code, reason = "checked by config validation (User Story 3)")]
    pub chain_id: u64,
    pub rpc_url: String,
    pub quote: Token,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    pub symbol: String,
    pub address: Address,
    pub decimals: u8,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Venue {
    pub name: String,
    pub kind: DexKind,
    pub chain: String,
    pub factory: Address,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DexKind {
    UniswapV3,
    PancakeV3,
}

/// Name of the environment variable that overrides a chain's RPC URL: `RPC_URL_<KEY UPPERCASED>`.
pub fn rpc_env_var(chain_key: &str) -> String {
    format!("RPC_URL_{}", chain_key.to_uppercase())
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    pub fn default_config() -> Self {
        Self::from_toml(DEFAULT_TOML).expect("built-in config/default.toml must parse")
    }

    /// Replace each chain's `rpc_url` with `RPC_URL_<CHAIN KEY UPPERCASED>` when that variable is set.
    pub fn apply_rpc_overrides(&mut self, env: impl Fn(&str) -> Option<String>) {
        for (key, chain) in &mut self.chains {
            if let Some(url) = env(&rpc_env_var(key)) {
                chain.rpc_url = url;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses() {
        let c = Config::default_config();
        assert_eq!(c.chains.len(), 4);
        assert_eq!(c.venues.len(), 4);
        assert_eq!(c.assets.len(), 2);
        assert_eq!(c.chains["bnb"].quote.decimals, 18);
        assert_eq!(c.venues[3].kind, DexKind::PancakeV3);
        assert_eq!(c.settings.interval_secs, 5);
        assert_eq!(c.settings.timeout_secs, 3);
    }

    #[test]
    fn settings_default_when_omitted() {
        let c = Config::from_toml("chains = {}\nvenues = []\nassets = {}").unwrap();
        assert_eq!(c.settings.interval_secs, 5);
        assert_eq!(c.settings.timeout_secs, 3);
    }

    #[test]
    fn rpc_override_replaces_only_matching_chain() {
        let mut c = Config::default_config();
        let original_eth = c.chains["ethereum"].rpc_url.clone();
        c.apply_rpc_overrides(|k| {
            (k == "RPC_URL_BASE").then(|| "http://localhost:8545".to_string())
        });
        assert_eq!(c.chains["base"].rpc_url, "http://localhost:8545");
        assert_eq!(c.chains["ethereum"].rpc_url, original_eth);
    }

    #[test]
    fn rpc_env_var_name() {
        assert_eq!(rpc_env_var("polygon"), "RPC_URL_POLYGON");
        assert_eq!(rpc_env_var("bnb"), "RPC_URL_BNB");
    }
}
