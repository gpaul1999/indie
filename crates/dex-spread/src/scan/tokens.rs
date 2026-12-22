//! Token universe from token lists, grouped into cross-chain assets (data-model.md "Token universe").

use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};

use alloy::primitives::Address;
use anyhow::{Context, Result};
use serde::Deserialize;

use super::config::ScanChain;
use crate::config::Token;

/// One token entry of a list on a scanned or unscanned chain (data-model.md ListedToken).
#[derive(Debug, Clone)]
pub struct ListedToken {
    pub chain_id: u64,
    pub address: Address,
    pub symbol: String,
    /// Raw value from the list; > 36 is skipped by `group_assets`.
    pub decimals: u32,
    pub bridge_info: Vec<(u64, Address)>,
}

pub struct TokenList {
    pub name: String,
    pub version: String,
    pub tokens: Vec<ListedToken>,
    /// Entries whose address is not an EVM address: (chain_id, symbol, address).
    pub invalid: Vec<(u64, String, String)>,
}

/// One asset with at most one token per scanned chain (data-model.md Asset).
#[derive(Debug, Clone)]
pub struct Asset {
    pub id: usize,
    pub label: String,
    /// chain_id → token
    pub members: BTreeMap<u64, Token>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub item: String,
    pub reason: String,
}

#[derive(Deserialize)]
struct RawList {
    name: String,
    version: RawVersion,
    tokens: Vec<RawToken>,
}

#[derive(Deserialize)]
struct RawVersion {
    major: u32,
    minor: u32,
    patch: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawToken {
    chain_id: u64,
    address: String,
    symbol: String,
    decimals: u32,
    #[serde(default)]
    extensions: Option<RawExtensions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawExtensions {
    #[serde(default)]
    bridge_info: Option<BTreeMap<String, RawBridge>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBridge {
    token_address: String,
}

/// Parse a list in the Token Lists JSON format (tokenlists.org).
pub fn parse_list(json: &str) -> Result<TokenList> {
    let raw: RawList = serde_json::from_str(json).context("invalid token list")?;
    let mut tokens = Vec::with_capacity(raw.tokens.len());
    let mut invalid = Vec::new();
    for t in raw.tokens {
        let Ok(address) = t.address.parse::<Address>() else {
            invalid.push((t.chain_id, t.symbol, t.address));
            continue;
        };
        let mut bridge_info = Vec::new();
        for (chain, b) in t.extensions.and_then(|e| e.bridge_info).unwrap_or_default() {
            let chain_id = chain
                .parse()
                .with_context(|| format!("{}: bridgeInfo chain id {chain:?}", t.symbol))?;
            // Bridges to non-EVM chains carry non-EVM addresses; they can never be scanned.
            if let Ok(target) = b.token_address.parse() {
                bridge_info.push((chain_id, target));
            }
        }
        tokens.push(ListedToken {
            chain_id: t.chain_id,
            address,
            symbol: t.symbol,
            decimals: t.decimals,
            bridge_info,
        });
    }
    let v = raw.version;
    Ok(TokenList {
        name: raw.name,
        version: format!("{}.{}.{}", v.major, v.minor, v.patch),
        tokens,
        invalid,
    })
}

const EMBEDDED: [&str; 6] = [
    include_str!("../../data/tokenlists/uniswap-default.tokenlist.json"),
    include_str!("../../data/tokenlists/pancakeswap-extended.json"),
    include_str!("../../data/tokenlists/pancakeswap-eth-default.json"),
    include_str!("../../data/tokenlists/pancakeswap-arbitrum-default.json"),
    include_str!("../../data/tokenlists/pancakeswap-base-default.json"),
    include_str!("../../data/tokenlists/coingecko-merged.json"),
];

/// The vendored snapshots (data/tokenlists/SOURCES.md), parsed.
pub fn embedded_lists() -> Vec<TokenList> {
    EMBEDDED
        .iter()
        .map(|json| parse_list(json).expect("embedded token list must parse"))
        .collect()
}

/// Group listed tokens of scanned chains into assets by union-find over `bridgeInfo` edges.
pub fn group_assets(
    lists: &[TokenList],
    chains: &BTreeMap<String, ScanChain>,
) -> (Vec<Asset>, Vec<Skipped>) {
    let scanned: HashSet<u64> = chains.values().map(|c| c.chain_id).collect();
    let stables: HashSet<(u64, Address)> = chains
        .values()
        .flat_map(|c| c.stables.iter().map(|s| (c.chain_id, s.address)))
        .collect();
    let mut skipped = Vec::new();
    let mut unscanned: BTreeMap<u64, usize> = BTreeMap::new();

    // Nodes in first-seen order; Address comparison is byte-wise, so case never matters.
    let mut nodes: Vec<&ListedToken> = Vec::new();
    let mut index: HashMap<(u64, Address), usize> = HashMap::new();
    for t in lists.iter().flat_map(|l| &l.tokens) {
        if !scanned.contains(&t.chain_id) {
            *unscanned.entry(t.chain_id).or_default() += 1;
        } else if t.decimals > 36 {
            skipped.push(Skipped {
                item: format!("{} on chain {}", t.symbol, t.chain_id),
                reason: format!("decimals {} > 36", t.decimals),
            });
        } else if let Entry::Vacant(slot) = index.entry((t.chain_id, t.address)) {
            slot.insert(nodes.len());
            nodes.push(t);
        }
    }
    for (chain_id, symbol, address) in lists.iter().flat_map(|l| &l.invalid) {
        if scanned.contains(chain_id) {
            skipped.push(Skipped {
                item: format!("{symbol} on chain {chain_id}"),
                reason: format!("invalid address {address:?}"),
            });
        } else {
            *unscanned.entry(*chain_id).or_default() += 1;
        }
    }
    for (chain_id, count) in unscanned {
        skipped.push(Skipped {
            item: format!("chain {chain_id}"),
            reason: format!("{count} tokens, chain not scanned"),
        });
    }

    let mut parent: Vec<usize> = (0..nodes.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    // Edges come from every entry, also from tokens on unscanned chains.
    for t in lists.iter().flat_map(|l| &l.tokens) {
        let ends: Vec<usize> = std::iter::once((t.chain_id, t.address))
            .chain(t.bridge_info.iter().copied())
            .filter_map(|key| index.get(&key).copied())
            .collect();
        for &other in ends.iter().skip(1) {
            let (ra, rb) = (find(&mut parent, ends[0]), find(&mut parent, other));
            // Keep the earlier node as root so components stay in list order.
            parent[ra.max(rb)] = ra.min(rb);
        }
    }

    // Components in order of their first node.
    let mut components: Vec<Vec<usize>> = Vec::new();
    let mut slot: HashMap<usize, usize> = HashMap::new();
    for i in 0..nodes.len() {
        let root = find(&mut parent, i);
        let s = *slot.entry(root).or_insert_with(|| {
            components.push(Vec::new());
            components.len() - 1
        });
        components[s].push(i);
    }

    let mut assets = Vec::new();
    for component in components {
        let mut members: BTreeMap<u64, Token> = BTreeMap::new();
        let mut first_symbol = None;
        for i in component {
            let t = nodes[i];
            if stables.contains(&(t.chain_id, t.address)) {
                continue;
            }
            if members.contains_key(&t.chain_id) {
                skipped.push(Skipped {
                    item: format!("{} {} on chain {}", t.symbol, t.address, t.chain_id),
                    reason: "ambiguous mapping: asset already has a token on this chain".into(),
                });
                continue;
            }
            first_symbol.get_or_insert_with(|| t.symbol.clone());
            members.insert(
                t.chain_id,
                Token {
                    symbol: t.symbol.clone(),
                    address: t.address,
                    decimals: t.decimals as u8,
                },
            );
        }
        let Some(first_symbol) = first_symbol else {
            continue;
        };
        let label = members.get(&1).map_or(first_symbol, |t| t.symbol.clone());
        assets.push(Asset {
            id: assets.len(),
            label,
            members,
        });
    }
    (assets, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(n: u8) -> Address {
        Address::with_last_byte(n)
    }

    fn chain(id: u64, weth: u8, usdc: u8) -> ScanChain {
        ScanChain {
            name: format!("chain {id}"),
            chain_id: id,
            rpc_url: String::new(),
            wrapped_native: Token {
                symbol: "WETH".into(),
                address: a(weth),
                decimals: 18,
            },
            stables: vec![Token {
                symbol: "USDC".into(),
                address: a(usdc),
                decimals: 6,
            }],
            l1_fee: None,
            send_rpc_url: None,
            explorer: None,
        }
    }

    fn chains() -> BTreeMap<String, ScanChain> {
        BTreeMap::from([
            ("ethereum".into(), chain(1, 0xe1, 0xe2)),
            ("optimism".into(), chain(10, 0x01, 0x02)),
            ("arbitrum".into(), chain(42161, 0xa1, 0xa2)),
        ])
    }

    fn entry(chain_id: u64, addr: Address, symbol: &str, decimals: u32, bridge: &str) -> String {
        let ext = if bridge.is_empty() {
            String::new()
        } else {
            format!(r#","extensions":{{"bridgeInfo":{{{bridge}}}}}"#)
        };
        format!(
            r#"{{"chainId":{chain_id},"address":"{addr}","symbol":"{symbol}","name":"x","decimals":{decimals}{ext}}}"#
        )
    }

    fn bridge(chain_id: u64, addr: Address) -> String {
        format!(r#""{chain_id}":{{"tokenAddress":"{addr}"}}"#)
    }

    fn list(entries: &[String]) -> TokenList {
        parse_list(&format!(
            r#"{{"name":"Test","version":{{"major":1,"minor":2,"patch":3}},"tokens":[{}]}}"#,
            entries.join(",")
        ))
        .unwrap()
    }

    fn by_label<'a>(assets: &'a [Asset], label: &str) -> &'a Asset {
        assets.iter().find(|x| x.label == label).unwrap()
    }

    #[test]
    fn parses_name_version_and_bridge_info() {
        let l = list(&[entry(1, a(5), "UNI", 18, &bridge(10, a(6)))]);
        assert_eq!(l.name, "Test");
        assert_eq!(l.version, "1.2.3");
        assert_eq!(l.tokens[0].bridge_info, vec![(10, a(6))]);
        assert_eq!(l.tokens[0].decimals, 18);
    }

    #[test]
    fn groups_by_bridge_info_on_mainnet_or_l2_entry() {
        let l = list(&[
            // mainnet entry declares the edge to Optimism
            entry(1, a(5), "UNI", 18, &bridge(10, a(6))),
            entry(10, a(6), "UNI", 18, ""),
            // L2 entry declares the edge to mainnet
            entry(1, a(7), "LINK", 18, ""),
            entry(42161, a(8), "LINK", 18, &bridge(1, a(7))),
        ]);
        let (assets, skipped) = group_assets(&[l], &chains());
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(by_label(&assets, "UNI").members.len(), 2);
        let link = by_label(&assets, "LINK");
        assert_eq!(link.members[&1].address, a(7));
        assert_eq!(link.members[&42161].address, a(8));
    }

    #[test]
    fn unscanned_chains_are_dropped_and_reported_once() {
        let l = list(&[
            entry(137, a(5), "FOO", 18, ""),
            entry(137, a(6), "BAR", 18, ""),
        ]);
        let (assets, skipped) = group_assets(&[l], &chains());
        assert!(assets.is_empty());
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].item.contains("137") && skipped[0].reason.contains("2 tokens"));
    }

    #[test]
    fn address_identity_is_case_insensitive_and_lists_merge() {
        let upper = format!("{:#x}", a(0xab)).to_uppercase().replace("0X", "0x");
        let first = list(&[entry(1, a(0xab), "AAVE", 18, &bridge(42161, a(9)))]);
        let second = parse_list(&format!(
            r#"{{"name":"Pancake","version":{{"major":0,"minor":0,"patch":1}},"tokens":[{{"chainId":1,"address":"{upper}","symbol":"AAVE","name":"x","decimals":18}},{}]}}"#,
            entry(42161, a(9), "AAVE", 18, "")
        ))
        .unwrap();
        let (assets, _) = group_assets(&[first, second], &chains());
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].members.len(), 2);
    }

    #[test]
    fn pancake_only_token_is_single_chain_asset() {
        let l = list(&[entry(42161, a(5), "CAKE", 18, "")]);
        let (assets, _) = group_assets(&[l], &chains());
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].label, "CAKE");
        assert_eq!(
            assets[0].members.keys().copied().collect::<Vec<_>>(),
            [42161]
        );
    }

    #[test]
    fn non_evm_addresses_are_skipped_not_fatal() {
        let l = parse_list(
            r#"{"name":"T","version":{"major":1,"minor":0,"patch":0},"tokens":[
            {"chainId":501000101,"address":"5mbK36SZ7J19An8jFochhQS4of8g6BwUjbeCSxBSoWdp","symbol":"SOL1","name":"x","decimals":9},
            {"chainId":1,"address":"not-an-address","symbol":"BAD","name":"x","decimals":18},
            {"chainId":1,"address":"0x0000000000000000000000000000000000000005","symbol":"UNI","name":"x","decimals":18,
             "extensions":{"bridgeInfo":{"501000101":{"tokenAddress":"5mbK36SZ7J19An8jFochhQS4of8g6BwUjbeCSxBSoWdp"}}}}]}"#,
        )
        .unwrap();
        assert_eq!(l.tokens.len(), 1);
        assert!(l.tokens[0].bridge_info.is_empty());
        let (assets, skipped) = group_assets(&[l], &chains());
        assert_eq!(assets.len(), 1);
        assert!(
            skipped
                .iter()
                .any(|s| s.item == "BAD on chain 1" && s.reason.contains("invalid address"))
        );
        assert!(skipped.iter().any(|s| s.item == "chain 501000101"));
    }

    #[test]
    fn decimals_over_36_are_skipped() {
        let l = list(&[entry(1, a(5), "BIG", 40, "")]);
        let (assets, skipped) = group_assets(&[l], &chains());
        assert!(assets.is_empty());
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].item.contains("BIG") && skipped[0].reason.contains("decimals"));
    }

    #[test]
    fn two_members_on_one_chain_keep_first() {
        let l = list(&[
            entry(1, a(5), "USDX", 18, &bridge(10, a(6))),
            entry(10, a(6), "USDX", 18, ""),
            entry(10, a(7), "USDX.e", 18, &bridge(1, a(5))),
        ]);
        let (assets, skipped) = group_assets(&[l], &chains());
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].members[&10].address, a(6));
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].item.contains("USDX.e") && skipped[0].reason.contains("ambiguous"));
    }

    #[test]
    fn label_prefers_ethereum_member() {
        let l = list(&[
            entry(10, a(6), "WBTC.op", 8, ""),
            entry(1, a(5), "WBTC", 8, &bridge(10, a(6))),
        ]);
        let (assets, _) = group_assets(&[l], &chains());
        assert_eq!(assets[0].label, "WBTC");
        let l = list(&[
            entry(42161, a(8), "ARB", 18, ""),
            entry(10, a(9), "ARB.op", 18, &bridge(42161, a(8))),
        ]);
        let (assets, _) = group_assets(&[l], &chains());
        assert_eq!(assets[0].label, "ARB");
    }

    #[test]
    fn stables_are_never_assets_wrapped_native_is() {
        let l = list(&[
            entry(1, a(0xe2), "USDC", 6, &bridge(10, a(0x30))),
            entry(10, a(0x30), "USDC.e", 6, ""),
            entry(1, a(0xe1), "WETH", 18, &bridge(10, a(0x01))),
            entry(10, a(0x01), "WETH", 18, ""),
        ]);
        let (assets, _) = group_assets(&[l], &chains());
        // The configured stable on Ethereum is removed; the bridged USDC.e on Optimism stays.
        let usdc = by_label(&assets, "USDC.e");
        assert_eq!(usdc.members.keys().copied().collect::<Vec<_>>(), [10]);
        assert_eq!(by_label(&assets, "WETH").members.len(), 2);
        assert!(assets.iter().enumerate().all(|(i, x)| x.id == i));
    }

    #[test]
    fn embedded_uniswap_snapshot_has_many_multichain_assets() {
        let config = super::super::config::ScanConfig::default_config();
        let (assets, _) = group_assets(&embedded_lists(), &config.chains);
        let multi = assets.iter().filter(|x| x.members.len() >= 2).count();
        assert!(multi >= 250, "only {multi} multi-chain assets");
    }
}
