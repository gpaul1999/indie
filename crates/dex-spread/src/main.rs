mod config;
mod dex;
mod format;
mod price;
mod scan;
mod spread;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use futures::future::join_all;

use config::{Config, Token, Venue};
use format::{AssetGroup, Row, render};
use spread::Observation;

/// Read-only monitor of one asset's price spread across DEXes on several EVM chains.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Fetch once, print the table and exit.
    #[arg(long)]
    once: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Scan token lists across chains and DEXes for price deviations.
    Scan,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(Command::Scan) = args.command {
        std::process::exit(run_scan().await);
    }
    if !args.once {
        eprintln!("watch mode is not implemented yet (User Story 2); running once");
    }

    let mut config = Config::default_config();
    config.apply_rpc_overrides(|key| std::env::var(key).ok());

    let mut providers = BTreeMap::new();
    for (key, chain) in &config.chains {
        let url = chain
            .rpc_url
            .parse()
            .with_context(|| format!("chains.{key}.rpc_url: invalid URL"))?;
        providers.insert(
            key.as_str(),
            ProviderBuilder::new().connect_http(url).erased(),
        );
    }

    let timeout = Duration::from_secs(config.settings.timeout_secs);
    let groups = fetch_all(&config, &providers, timeout).await;
    print!(
        "{}",
        render(&header(), &groups, std::io::stdout().is_terminal())
    );
    Ok(())
}

/// Query every asset × venue concurrently; each query is bounded by `timeout`.
async fn fetch_all(
    config: &Config,
    providers: &BTreeMap<&str, DynProvider>,
    timeout: Duration,
) -> Vec<AssetGroup> {
    let mut groups = Vec::new();
    let mut queries = Vec::new();
    for (asset, tokens) in &config.assets {
        let mut rows = Vec::new();
        for venue in &config.venues {
            let (Some(token), Some(chain)) =
                (tokens.get(&venue.chain), config.chains.get(&venue.chain))
            else {
                continue;
            };
            rows.push(Row {
                venue: format!("{} · {}", venue.name, chain.name),
                pair: format!("{}/{}", token.symbol, chain.quote.symbol),
                observation: Observation::Pending,
            });
            let provider = &providers[venue.chain.as_str()];
            queries.push(query(provider, venue, token, &chain.quote, timeout));
        }
        groups.push(AssetGroup {
            asset: asset.clone(),
            rows,
        });
    }

    let mut results = join_all(queries).await.into_iter();
    for row in groups.iter_mut().flat_map(|g| g.rows.iter_mut()) {
        row.observation = results.next().expect("one result per row");
    }
    groups
}

async fn query(
    provider: &DynProvider,
    venue: &Venue,
    asset: &Token,
    quote: &Token,
    timeout: Duration,
) -> Observation {
    let read = async {
        let Some(pool) = dex::discover_pool(provider, venue, asset, quote).await? else {
            return Ok(None);
        };
        dex::read_price(provider, venue.kind, &pool, asset.decimals, quote.decimals)
            .await
            .map(Some)
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(Ok(Some(price))) => Observation::Fresh {
            price,
            at: Instant::now(),
        },
        Ok(Ok(None)) => Observation::NoPool,
        Ok(Err(e)) => Observation::Unavailable {
            reason: short_reason(&e),
        },
        Err(_) => Observation::Unavailable {
            reason: "timeout".into(),
        },
    }
}

/// First line of the error, at most 60 characters, so the table stays readable.
fn short_reason(e: &anyhow::Error) -> String {
    let text = e.to_string();
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(60) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

fn header() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        % 86_400;
    format!(
        "Updated {:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// `dex-spread scan` (contracts/cli-scan.md); returns the process exit code.
async fn run_scan() -> i32 {
    let mut config = scan::config::ScanConfig::default_config();
    config.apply_rpc_overrides(|key| std::env::var(key).ok());
    let lists = scan::tokens::embedded_lists();
    let report = scan::run(&config, &lists).await;
    print!(
        "{}",
        scan::report::render_terminal(&report, report.settings.top)
    );
    match write_scan_files(&report) {
        Ok((csv, json)) => println!("Saved {} and {}", csv.display(), json.display()),
        Err(e) => {
            eprintln!("error: cannot write output files: {e:#}");
            return 1;
        }
    }
    if !report
        .chains
        .iter()
        .any(|c| c.status == scan::report::ChainStatus::Ok)
    {
        eprintln!("error: no chain could be scanned");
        return 1;
    }
    0
}

/// Write the CSV and JSON files of a scan into `out_dir` (created if missing); never overwrites.
fn write_scan_files(report: &scan::report::ScanReport) -> Result<(PathBuf, PathBuf)> {
    let dir = &report.settings.out_dir;
    std::fs::create_dir_all(dir).with_context(|| format!("{}", dir.display()))?;
    let (csv, json) = scan::report::unique_paths(dir, report.started_at);
    let create = |path: &PathBuf| {
        File::create_new(path)
            .map(BufWriter::new)
            .with_context(|| format!("{}", path.display()))
    };
    scan::report::write_csv(report, create(&csv)?)?;
    scan::report::write_json(report, create(&json)?)?;
    Ok((csv, json))
}
