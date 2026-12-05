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
mod links;
mod dump;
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
        /// How many rows go in one row group of the pages.
        #[arg(long, default_value_t = 1_000)]
        row_group_rows: usize,
        /// How many rows go in one row group of the index.
        #[arg(long, default_value_t = 10_000)]
        index_row_group_rows: usize,
        /// The codec for the pages column.
        #[arg(long, default_value = "zstd")]
        compression: String,
        /// The compression level, when the codec has one.
        #[arg(long)]
        compression_level: Option<i32>,
        /// Where the dump came from, for the manifest.
        #[arg(long, default_value = "")]
        source: String,
        /// The date of the dump, for the manifest.
        #[arg(long, default_value = "")]
        dump_date: String,
    },

    /// Convert a dump into shards, in one pass and without a cache.
    Convert {
        /// The dump split files to read. Not needed when `--dump` is given.
        #[arg(required = false)]
        input: Vec<PathBuf>,
        /// The dump to read, as `wkpd find` printed it. Its files are fetched
        /// one at a time, and deleted once they have been read.
        #[arg(long)]
        dump: Option<PathBuf>,
        /// A command to upload each finished file with. It is run through a
        /// shell with two arguments: the file's path here, and the path it
        /// should have in the repository.
        #[arg(long)]
        upload_cmd: Option<String>,
        /// Where to put the shards.
        #[arg(long, short)]
        out: PathBuf,
        /// How many pages go in one shard.
        #[arg(long, default_value_t = 200_000)]
        shard_pages: usize,
        /// How many rows go in one row group of the pages.
        #[arg(long, default_value_t = 1_000)]
        row_group_rows: usize,
        /// How many rows go in one row group of the index.
        #[arg(long, default_value_t = 10_000)]
        index_row_group_rows: usize,
        /// The codec for the pages column.
        #[arg(long, default_value = "zstd")]
        compression: String,
        /// The compression level, when the codec has one.
        #[arg(long)]
        compression_level: Option<i32>,
        /// Check every page's text against the length and hash the dump gives.
        #[arg(long)]
        verify: bool,
        /// Where the dump came from, for the manifest.
        #[arg(long, default_value = "")]
        source: String,
        /// The date of the dump, for the manifest.
        #[arg(long, default_value = "")]
        dump_date: String,
    },

    /// Write the dataset card.
    Card {
        /// The built dataset, which holds the manifest.
        #[arg(long, short)]
        out: PathBuf,
        /// The language, for the card's title.
        #[arg(long)]
        lang: String,
    },

    /// Find the newest finished dump of a language.
    Find {
        /// The language code, e.g. `en` or `zh`.
        #[arg(long)]
        lang: String,
    },

    /// Fetch the files of a dump.
    Fetch {
        /// The dump to fetch, as `wkpd find` printed it.
        #[arg(long)]
        dump: PathBuf,
        /// Where to put the files.
        #[arg(long, short)]
        out: PathBuf,
        /// How many files to fetch at once. Wikimedia rate-limits by address,
        /// so two is usually plenty.
        #[arg(long, default_value_t = 2)]
        parallel: usize,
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
            for (path, report) in input.iter().zip(parse::parse_all(&input, &out, verify)?) {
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
                total.other_models += report.other_models;
                total.stripped_pages += report.stripped_pages;
                total.bytes_disagree += report.bytes_disagree;
            }
            eprintln!(
                "total: {} pages, {:.1} MB of text, {} redirects, {} length checks, {} hash checks, {} saved with CRLF, {} without a trailing newline, {} not wikitext, {} byte counts disagree",
                total.pages,
                total.bytes as f64 / 1_048_576.0,
                total.redirects,
                total.bytes_checked,
                total.sha1_checked,
                total.crlf_pages,
                total.other_models,
                total.stripped_pages,
                total.bytes_disagree,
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
            index_row_group_rows,
            compression,
            compression_level,
            source,
            dump_date,
        } => {
            let options = build::WriteOptions {
                shard_pages,
                row_group_rows,
                index_row_group_rows,
                compression: compression.clone(),
                compression_level,
                source,
                dump_date,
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
        Command::Find { lang } => {
            let dump = dump::latest_complete(&lang)?;
            println!("{}", serde_json::to_string_pretty(&dump)?);
        }
        Command::Fetch {
            dump,
            out,
            parallel,
        } => {
            let text = std::fs::read_to_string(&dump)?;
            let found: dump::Dump = serde_json::from_str(&text)?;
            dump::fetch(&found, &out, parallel)?;
            eprintln!("fetched {} files into {}", found.files.len(), out.display());
        }
        Command::Convert {
            input,
            dump,
            upload_cmd,
            out,
            shard_pages,
            row_group_rows,
            index_row_group_rows,
            compression,
            compression_level,
            verify,
            source,
            dump_date,
        } => {
            let options = build::WriteOptions {
                shard_pages,
                row_group_rows,
                index_row_group_rows,
                compression,
                compression_level,
                source,
                dump_date,
                ..Default::default()
            };
            let sources: Vec<dump::Source> = match &dump {
                Some(path) => {
                    let text = std::fs::read_to_string(path)?;
                    let found: dump::Dump = serde_json::from_str(&text)?;
                    found.files.iter().cloned().map(dump::Source::Remote).collect()
                }
                None => input.iter().cloned().map(dump::Source::Local).collect(),
            };
            let report = build::convert(&sources, &out, &options, verify, &upload_cmd)?;
            eprintln!(
                "{} shards, {} pages, {:.1} MB of Parquet",
                report.shards,
                report.pages,
                report.bytes as f64 / 1_048_576.0,
            );
        }
        Command::Card { out, lang } => {
            let manifest: build::Manifest =
                serde_json::from_slice(&std::fs::read(out.join("manifest.json"))?)?;
            let path = out.join("README.md");
            build::card(&path, &lang, &manifest)?;
            eprintln!("wrote {}", path.display());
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
