//! wkpd — Wikipedia dumps as Parquet.
//!
//! Three stages, deliberately separate:
//!
//! * `parse` reads a dump split file into an Arrow cache. It is the expensive
//!   stage, and it is run once.
//! * `build` turns the cache into Parquet shards and an index. It is cheap, and
//!   it is run as many times as the compression experiments need.
//! * `bench` runs `build` over a range of encodings and reports what each one
//!   costs in bytes and in lookup time.
//!
//! The split between them is the whole point: how a page is encoded is a
//! question worth asking many times, and answering it should not cost a
//! re-parse of the dump.

mod build;
mod parse;
mod schema;
mod xml;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "wkpd", version, about = "Wikipedia dumps as Parquet")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Read dump split files into an Arrow cache.
    Parse {
        /// The dump split files to read.
        #[arg(required = true)]
        input: Vec<PathBuf>,
        /// Where to put the cache.
        #[arg(long, short)]
        out: PathBuf,
        /// Check every page's text against the length and hash the dump gives.
        #[arg(long)]
        verify: bool,
    },

    /// Turn a cache into Parquet shards and an index.
    Build {
        /// The cache directory.
        #[arg(long, short)]
        cache: PathBuf,
        /// Where to put the shards.
        #[arg(long, short)]
        out: PathBuf,
        /// How many pages go in one shard.
        #[arg(long, default_value_t = 200_000)]
        shard_pages: usize,
        /// How many rows go in one row group.
        #[arg(long, default_value_t = 10_000)]
        row_group_rows: usize,
        /// The codec for the pages column.
        #[arg(long, default_value = "zstd")]
        compression: String,
        /// The compression level, when the codec has one.
        #[arg(long)]
        compression_level: Option<i32>,
    },

    /// Measure what the encodings cost.
    Bench {
        /// The cache directory.
        #[arg(long, short)]
        cache: PathBuf,
        /// Where to put the results.
        #[arg(long, short)]
        out: PathBuf,
        /// How many pages go in one shard.
        #[arg(long, default_value_t = 200_000)]
        shard_pages: usize,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Parse {
            input,
            out,
            verify,
        } => {
            let mut total = parse::ParseReport::default();
            for path in &input {
                let report = parse::parse_split(path, &out, verify)?;
                eprintln!(
                    "{}: {} pages, {:.1} MB of text, {} namespaces, {} redirects",
                    path.display(),
                    report.pages,
                    report.bytes as f64 / 1_048_576.0,
                    report.namespaces.len(),
                    report.redirects,
                );
                total.pages += report.pages;
                total.bytes += report.bytes;
                total.redirects += report.redirects;
                for (ns, count) in report.namespaces {
                    *total.namespaces.entry(ns).or_default() += count;
                }
                total.bytes_checked += report.bytes_checked;
                total.sha1_checked += report.sha1_checked;
                total.crlf_pages += report.crlf_pages;
            }
            eprintln!(
                "total: {} pages, {:.1} MB of text, {} redirects, {} length checks, {} hash checks, {} saved with CRLF",
                total.pages,
                total.bytes as f64 / 1_048_576.0,
                total.redirects,
                total.bytes_checked,
                total.sha1_checked,
                total.crlf_pages,
            );
            let mut namespaces: Vec<_> = total.namespaces.iter().collect();
            namespaces.sort_by_key(|(ns, _)| **ns);
            for (ns, count) in namespaces {
                eprintln!(
                    "  ns {ns}: {count} pages ({:.1}%)",
                    100.0 * *count as f64 / total.pages.max(1) as f64
                );
            }
        }
        Command::Build {
            cache,
            out,
            shard_pages,
            row_group_rows,
            compression,
            compression_level,
        } => {
            let options = build::WriteOptions {
                shard_pages,
                row_group_rows,
                compression: compression.clone(),
                compression_level,
                ..Default::default()
            };
            let report = build::build(&cache, &out, &options)?;
            eprintln!(
                "{} shards, {} pages, {:.1} MB of Parquet",
                report.shards,
                report.pages,
                report.bytes as f64 / 1_048_576.0,
            );
        }
        Command::Bench {
            cache,
            out,
            shard_pages,
        } => {
            let report = build::bench(&cache, &out, shard_pages)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    }
    Ok(())
}
