//! Stage 1: the dump becomes a cache of Arrow tables.
//!
//! The cache exists so that stage 2 — writing Parquet — can be run as many
//! times as the compression experiments need, without reading 120 GB of XML
//! again. One cache file per split file of the dump, because the split files
//! are independent documents and are read in parallel.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use anyhow::{Context, Result};
use arrow_array::RecordBatch;
use arrow_ipc::writer::{FileWriter, IpcWriteOptions};
use arrow_ipc::CompressionType;

use crate::schema::PageBuilder;
use crate::xml::PageParser;

/// What one split file turned into.
#[derive(Debug, Default)]
pub struct ParseReport {
    pub pages: u64,
    pub bytes: u64,
    pub namespaces: std::collections::BTreeMap<i32, u64>,
    pub redirects: u64,
    pub bytes_checked: u64,
    pub sha1_checked: u64,
    pub crlf_pages: u64,
    pub other_models: u64,
    pub stripped_pages: u64,
    pub bytes_disagree: u64,
}

/// Read one split file of a dump into the cache.
pub fn parse_split(input: &Path, cache_dir: &Path, verify: bool) -> Result<ParseReport> {
    let file = File::open(input).with_context(|| format!("opening {}", input.display()))?;
    // Wikimedia writes its dumps as *multistream* bzip2: several bzip2 streams
    // in one file. A plain decoder stops at the end of the first one and
    // reports a clean end of input — on the English dump that is 2,752 bytes
    // and a handful of pages, silently. The multi decoder reads them all.
    let reader: Box<dyn std::io::BufRead> = if input.extension().is_some_and(|e| e == "bz2") {
        Box::new(BufReader::with_capacity(
            1 << 20,
            bzip2::read::MultiBzDecoder::new(file),
        ))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, file))
    };

    let mut parser = PageParser::new(reader);
    parser.verify = verify;

    let mut builder = PageBuilder::new();
    let mut report = ParseReport::default();
    let mut batch = Vec::new();

    while let Some(page) = parser.next_page()? {
        report.pages += 1;
        report.bytes += page.text.len() as u64;
        *report.namespaces.entry(page.ns).or_default() += 1;
        if page.is_redirect {
            report.redirects += 1;
        }
        builder.push(&page);
        if builder.len() >= 65_536 {
            batch.push(builder.finish());
        }
    }
    if !builder.is_empty() {
        batch.push(builder.finish());
    }
    report.bytes_checked = parser.checks.bytes_checked;
    report.sha1_checked = parser.checks.sha1_checked;
    report.crlf_pages = parser.checks.crlf_pages;
    report.other_models = parser.checks.other_models;
    report.stripped_pages = parser.checks.stripped_pages;
    report.bytes_disagree = parser.checks.bytes_disagree;

    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("creating {}", cache_dir.display()))?;
    let out = cache_path(cache_dir, input);
    write_ipc(&out, &batch)?;
    Ok(report)
}

/// Where the cache file for a split file goes.
pub fn cache_path(cache_dir: &Path, input: &Path) -> PathBuf {
    let stem = input
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "split".to_string());
    let stem = stem.strip_suffix(".bz2").unwrap_or(&stem);
    let stem = stem.strip_suffix(".xml").unwrap_or(stem);
    cache_dir.join(format!("{stem}.arrow"))
}

fn write_ipc(path: &Path, batches: &[RecordBatch]) -> Result<()> {
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let options = IpcWriteOptions::try_new(64, false, arrow_ipc::MetadataVersion::V5)
        .expect("the default IPC options are valid")
        .try_with_compression(Some(CompressionType::ZSTD))
        .expect("zstd is a compression the IPC format can use");
    let mut writer = FileWriter::try_new_with_options(
        BufWriter::with_capacity(1 << 20, file),
        batches.first().map(|b| b.schema()).unwrap().as_ref(),
        options,
    )
    .with_context(|| format!("writing {}", path.display()))?;
    for batch in batches {
        writer.write(batch)?;
    }
    writer.finish()?;
    Ok(())
}

/// Read every split file of a dump into the cache, in parallel.
///
/// The split files of a dump are independent documents, so there is nothing
/// to coordinate: each one is read, parsed and written on its own.
pub fn parse_all(inputs: &[PathBuf], cache_dir: &Path, verify: bool) -> Result<Vec<ParseReport>> {
    inputs
        .par_iter()
        .map(|path| parse_split(path, cache_dir, verify))
        .collect()
}

/// A parser over one split file of a dump.
pub fn page_parser(
    input: &Path,
    verify: bool,
) -> Result<crate::xml::PageParser<Box<dyn std::io::BufRead>>> {
    let file = File::open(input).with_context(|| format!("opening {}", input.display()))?;
    // Wikimedia writes its dumps as *multistream* bzip2: several bzip2
    // streams in one file. A plain decoder stops at the end of the first one
    // and reports a clean end of input — on the English dump that is 2,752
    // bytes and a handful of pages, silently.
    let reader: Box<dyn std::io::BufRead> = if input.extension().is_some_and(|e| e == "bz2") {
        Box::new(BufReader::with_capacity(
            1 << 20,
            bzip2::read::MultiBzDecoder::new(file),
        ))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, file))
    };
    let mut parser = crate::xml::PageParser::new(reader);
    parser.verify = verify;
    Ok(parser)
}
