//! Stage 2: the cache becomes Parquet shards, an index, and a manifest.
//!
//! This stage is cheap enough to run again for every encoding worth trying,
//! which is why it is separate from parsing.
//!
//! The shape of the output:
//!
//! ```text
//! data/page_id_range=0000000001-0000200000.parquet
//! index/index.parquet
//! manifest.json
//! ```
//!
//! Shards are cut by page count, not by page id, because the dump is already
//! in page id order and the id ranges are not evenly spaced. The name carries
//! the range the shard actually holds, which is what the index points at.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use arrow_array::RecordBatch;
use arrow_ipc::reader::FileReader;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::{EnabledStatistics, WriterProperties};
use parquet::file::reader::FileReader as _;
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::schema::types::ColumnPath;
use serde::Serialize;

use crate::schema::{index_schema, page_schema};

/// How to write.
#[derive(Debug, Clone)]
pub struct WriteOptions {
    pub shard_pages: usize,
    pub row_group_rows: usize,
    pub compression: String,
    pub compression_level: Option<i32>,
    /// Per-column encodings, e.g. `page_id` -> `delta`.
    pub column_encodings: HashMap<String, String>,
    pub dictionary: bool,
    pub data_page_version: u8,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            shard_pages: 200_000,
            row_group_rows: 10_000,
            compression: "zstd".to_string(),
            compression_level: None,
            column_encodings: HashMap::new(),
            dictionary: true,
            data_page_version: 2,
        }
    }
}

/// What a build produced.
#[derive(Debug, Default, Serialize)]
pub struct BuildReport {
    pub shards: usize,
    pub pages: u64,
    pub bytes: u64,
    pub index_bytes: u64,
    pub index_rows: u64,
}

/// What the manifest says.
#[derive(Debug, Serialize)]
struct Manifest {
    format_version: u32,
    pages: u64,
    shards: Vec<ShardEntry>,
    index: IndexEntry,
    license: String,
    source: String,
}

#[derive(Debug, Serialize)]
struct ShardEntry {
    file: String,
    page_id_min: i32,
    page_id_max: i32,
    rows: u64,
    bytes: u64,
}

#[derive(Debug, Serialize)]
struct IndexEntry {
    file: String,
    rows: u64,
    bytes: u64,
}

/// One index row, kept with the shard number rather than the shard's name so
/// that the name is written once per shard instead of once per page.
struct IndexRow {
    title: String,
    page_id: i32,
    ns: i32,
    is_redirect: bool,
    shard: u32,
}

/// Build the shards, the index and the manifest.
pub fn build(cache: &Path, out: &Path, options: &WriteOptions) -> Result<BuildReport> {
    let files = cache_files(cache)?;
    if files.is_empty() {
        bail!("no cache files in {}", cache.display());
    }

    let data_dir = out.join("data");
    let index_dir = out.join("index");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&index_dir)?;

    let properties = writer_properties(options)?;
    let mut report = BuildReport::default();
    let mut shard_entries: Vec<ShardEntry> = Vec::new();
    let mut index_rows: Vec<IndexRow> = Vec::new();
    let mut shard: Vec<RecordBatch> = Vec::new();
    let mut shard_rows = 0usize;
    let mut shard_min = i32::MAX;
    let mut shard_max = i32::MIN;
    let mut shard_number = 0u32;

    for path in &files {
        let reader = FileReader::try_new(
            BufReader::with_capacity(1 << 20, File::open(path)?),
            None,
        )
        .with_context(|| format!("opening the cache file {}", path.display()))?;

        for batch in reader {
            let batch = batch?;
            let page_ids = batch
                .column(0)
                .as_any()
                .downcast_ref::<arrow_array::Int32Array>()
                .expect("page_id is an int32");

            if shard_rows + batch.num_rows() > options.shard_pages && shard_rows > 0 {
                let entry = write_shard(
                    &mut shard,
                    &data_dir,
                    shard_number,
                    shard_min,
                    shard_max,
                    shard_rows,
                    &properties,
                    &mut index_rows,
                )?;
                report.bytes += entry.bytes;
                shard_entries.push(entry);
                shard_number += 1;
                shard.clear();
                shard_rows = 0;
                shard_min = i32::MAX;
                shard_max = i32::MIN;
            }

            for row in 0..batch.num_rows() {
                let id = page_ids.value(row);
                shard_min = shard_min.min(id);
                shard_max = shard_max.max(id);
            }
            shard_rows += batch.num_rows();
            report.pages += batch.num_rows() as u64;
            shard.push(batch);
        }
    }

    if shard_rows > 0 {
        let entry = write_shard(
            &mut shard,
            &data_dir,
            shard_number,
            shard_min,
            shard_max,
            shard_rows,
            &properties,
            &mut index_rows,
        )?;
        report.bytes += entry.bytes;
        shard_entries.push(entry);
    }
    report.shards = shard_entries.len();

    // The index wants every page, which means holding every title. For the
    // English dump that is a couple of gigabytes — acceptable, and the price of
    // an index that is sorted, which is what makes a lookup a range scan.
    let mut all = index_rows;
    all.sort_by(|a, b| a.title.cmp(&b.title));
    report.index_rows = all.len() as u64;

    let index_path = index_dir.join("index.parquet");
    let index_bytes = write_index(&index_path, &all, &shard_entries, options)?;
    report.index_bytes = index_bytes;

    let manifest = Manifest {
        format_version: 1,
        pages: report.pages,
        shards: shard_entries,
        index: IndexEntry {
            file: "index/index.parquet".to_string(),
            rows: report.index_rows,
            bytes: index_bytes,
        },
        license: "CC BY-SA 4.0".to_string(),
        source: "https://dumps.wikimedia.org/".to_string(),
    };
    let manifest_path = out.join("manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest)?,
    )?;

    Ok(report)
}

fn collect_index(batch: &RecordBatch, shard: u32, out: &mut Vec<IndexRow>) -> Result<()> {
    let page_ids = batch
        .column(0)
        .as_any()
        .downcast_ref::<arrow_array::Int32Array>()
        .expect("page_id is an int32");
    let titles = batch
        .column(1)
        .as_any()
        .downcast_ref::<arrow_array::StringArray>()
        .expect("title is a string");
    let namespaces = batch
        .column(2)
        .as_any()
        .downcast_ref::<arrow_array::Int32Array>()
        .expect("ns is an int32");
    let redirects = batch
        .column(4)
        .as_any()
        .downcast_ref::<arrow_array::BooleanArray>()
        .expect("is_redirect is a boolean");

    out.reserve(batch.num_rows());
    for row in 0..batch.num_rows() {
        out.push(IndexRow {
            title: titles.value(row).to_string(),
            page_id: page_ids.value(row),
            ns: namespaces.value(row),
            is_redirect: redirects.value(row),
            shard,
        });
    }
    Ok(())
}

fn write_shard(
    batches: &mut Vec<RecordBatch>,
    data_dir: &Path,
    number: u32,
    min_id: i32,
    max_id: i32,
    rows: usize,
    properties: &WriterProperties,
    index_rows: &mut Vec<IndexRow>,
) -> Result<ShardEntry> {
    let name = format!("page_id_range={min_id:010}-{max_id:010}.parquet");
    let path = data_dir.join(&name);
    let file = File::create(&path).with_context(|| format!("creating {}", path.display()))?;
    let mut writer = ArrowWriter::try_new(
        BufWriter::with_capacity(1 << 20, file),
        page_schema(),
        Some(properties.clone()),
    )?;
    for batch in batches.drain(..) {
        collect_index(&batch, number, index_rows)?;
        writer.write(&batch)?;
    }
    writer.close()?;

    let bytes = std::fs::metadata(&path)?.len();
    Ok(ShardEntry {
        file: format!("data/{name}"),
        page_id_min: min_id,
        page_id_max: max_id,
        rows: rows as u64,
        bytes,
    })
}

fn write_index(
    path: &Path,
    rows: &[IndexRow],
    shards: &[ShardEntry],
    options: &WriteOptions,
) -> Result<u64> {
    use arrow_array::builder::{BooleanBuilder, Int32Builder, StringBuilder};

    let mut title = StringBuilder::new();
    let mut page_id = Int32Builder::new();
    let mut ns = Int32Builder::new();
    let mut is_redirect = BooleanBuilder::new();
    let mut range_file = StringBuilder::new();

    for row in rows {
        title.append_value(&row.title);
        page_id.append_value(row.page_id);
        ns.append_value(row.ns);
        is_redirect.append_value(row.is_redirect);
        range_file.append_value(&shards[row.shard as usize].file);
    }

    let batch = arrow_array::RecordBatch::try_new(
        index_schema(),
        vec![
            std::sync::Arc::new(title.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(page_id.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(ns.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(is_redirect.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(range_file.finish()) as arrow_array::ArrayRef,
        ],
    )?;

    let properties = writer_properties(options)?;
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut writer = ArrowWriter::try_new(
        BufWriter::with_capacity(1 << 20, file),
        index_schema(),
        Some(properties),
    )?;
    writer.write(&batch)?;
    writer.close()?;
    Ok(std::fs::metadata(path)?.len())
}

fn writer_properties(options: &WriteOptions) -> Result<WriterProperties> {
    let compression = match options.compression.to_ascii_lowercase().as_str() {
        "none" => Compression::UNCOMPRESSED,
        "snappy" => Compression::SNAPPY,
        "gzip" => Compression::GZIP(Default::default()),
        "lzo" => Compression::LZO,
        "brotli" => Compression::BROTLI(Default::default()),
        "lz4" => Compression::LZ4_RAW,
        "zstd" => {
            let level = match options.compression_level {
                Some(level) => ZstdLevel::try_new(level)
                    .map_err(|e| anyhow::anyhow!("{e}"))?,
                None => ZstdLevel::default(),
            };
            Compression::ZSTD(level)
        }
        other => bail!("unknown compression {other:?}"),
    };

    let mut builder = WriterProperties::builder()
        .set_compression(compression)
        .set_max_row_group_row_count(Some(options.row_group_rows))
        .set_dictionary_enabled(options.dictionary)
        .set_statistics_enabled(EnabledStatistics::Page)
        .set_data_page_size_limit(1 << 20)
        .set_created_by("wkpd".to_string());

    for (column, encoding) in &options.column_encodings {
        let encoding = match encoding.to_ascii_lowercase().as_str() {
            "plain" => parquet::basic::Encoding::PLAIN,
            "delta" | "delta_binary_packed" => parquet::basic::Encoding::DELTA_BINARY_PACKED,
            "delta_byte_array" => parquet::basic::Encoding::DELTA_BYTE_ARRAY,
            "delta_length_byte_array" => parquet::basic::Encoding::DELTA_LENGTH_BYTE_ARRAY,
            "byte_stream_split" => parquet::basic::Encoding::BYTE_STREAM_SPLIT,
            other => bail!("unknown encoding {other:?}"),
        };
        builder = builder.set_column_encoding(ColumnPath::from(column.as_str()), encoding);
    }

    Ok(builder.build())
}

/// The cache files, in the order the pages should be laid down.
fn cache_files(cache: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(cache)
        .with_context(|| format!("reading the cache directory {}", cache.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "arrow"))
        .collect();
    files.sort();
    Ok(files)
}

/// What one encoding costs, in bytes and in what a lookup has to read.
#[derive(Debug, Serialize)]
pub struct BenchEntry {
    pub name: String,
    pub compression: String,
    pub compression_level: Option<i32>,
    pub column_encodings: HashMap<String, String>,
    pub dictionary: bool,
    pub row_group_rows: usize,
    pub shard_pages: usize,
    pub total_bytes: u64,
    pub index_bytes: u64,
    pub bytes_per_page: f64,
    /// The bytes a point lookup has to fetch: the row group that holds the page.
    pub lookup_bytes_p50: u64,
    pub lookup_bytes_max: u64,
}

/// Measure a range of encodings over the same cache.
pub fn bench(cache: &Path, out: &Path, shard_pages: usize) -> Result<Vec<BenchEntry>> {
    let mut entries = Vec::new();
    let candidates: Vec<(String, WriteOptions)> = vec![
        ("snappy".to_string(), WriteOptions { compression: "snappy".into(), ..Default::default() }),
        ("zstd-1".to_string(), WriteOptions { compression: "zstd".into(), compression_level: Some(1), ..Default::default() }),
        ("zstd-3".to_string(), WriteOptions { compression: "zstd".into(), compression_level: Some(3), ..Default::default() }),
        ("zstd-9".to_string(), WriteOptions { compression: "zstd".into(), compression_level: Some(9), ..Default::default() }),
        ("zstd-19".to_string(), WriteOptions { compression: "zstd".into(), compression_level: Some(19), ..Default::default() }),
        ("brotli".to_string(), WriteOptions { compression: "brotli".into(), ..Default::default() }),
    ];

    for (name, mut options) in candidates {
        let label = name.clone();
        options.shard_pages = shard_pages;
        let dir = out.join(format!("bench-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        let report = build(cache, &dir, &options)?;
        let lookups = lookup_bytes(&dir)?;
        entries.push(BenchEntry {
            name: label,
            compression: options.compression.clone(),
            compression_level: options.compression_level,
            column_encodings: options.column_encodings.clone(),
            dictionary: options.dictionary,
            row_group_rows: options.row_group_rows,
            shard_pages: options.shard_pages,
            total_bytes: report.bytes,
            index_bytes: report.index_bytes,
            bytes_per_page: report.bytes as f64 / report.pages.max(1) as f64,
            lookup_bytes_p50: lookups.0,
            lookup_bytes_max: lookups.1,
        });
        eprintln!("{name}: {} shards, {:.1} MB", report.shards, report.bytes as f64 / 1_048_576.0);
    }
    Ok(entries)
}

/// How many bytes a point lookup has to read, measured from the row groups.
fn lookup_bytes(dir: &Path) -> Result<(u64, u64)> {
    let mut sizes: Vec<u64> = Vec::new();
    let data_dir = dir.join("data");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&data_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "parquet"))
        .collect();
    files.sort();

    for path in files {
        let reader = SerializedFileReader::new(File::open(&path)?)?;
        let metadata = reader.metadata();
        for group in 0..metadata.num_row_groups() {
            let rg = metadata.row_group(group);
            let total: u64 = (0..rg.num_columns())
                .map(|c| rg.column(c).compressed_size() as u64)
                .sum();
            sizes.push(total);
        }
    }
    if sizes.is_empty() {
        return Ok((0, 0));
    }
    sizes.sort_unstable();
    Ok((sizes[sizes.len() / 2], *sizes.last().unwrap()))
}
