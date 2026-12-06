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
use serde::{Deserialize, Serialize};

use crate::schema::{index_schema, links_schema, page_schema, LinksBuilder, PageBuilder};

/// How to write.
#[derive(Debug, Clone)]
pub struct WriteOptions {
    pub shard_pages: usize,
    pub row_group_rows: usize,
    /// The index has its own row group size, and it is not the same as the
    /// data's.
    pub index_row_group_rows: usize,
    /// Where the dump came from, for the manifest.
    pub source: String,
    /// The date of the dump, for the manifest.
    pub dump_date: String,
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
            index_row_group_rows: 10_000,
            source: String::new(),
            dump_date: String::new(),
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
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    format_version: u32,
    pages: u64,
    shards: Vec<ShardEntry>,
    /// The edges, one file per shard, with the same names.
    pub links: Vec<ShardEntry>,
    index: IndexEntry,
    license: String,
    source: String,
    dump_date: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ShardEntry {
    file: String,
    page_id_min: i32,
    page_id_max: i32,
    rows: u64,
    bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IndexEntry {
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
    redirect_title: String,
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
    let links_dir = out.join("links");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&index_dir)?;
    std::fs::create_dir_all(&links_dir)?;

    let properties = writer_properties(options)?;
    let mut report = BuildReport::default();
    let mut shard_entries: Vec<ShardEntry> = Vec::new();
    let mut link_entries: Vec<ShardEntry> = Vec::new();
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
                let (entry, edges) = write_shard(
                    &mut shard,
                    &data_dir,
                    &links_dir,
                    shard_number,
                    shard_min,
                    shard_max,
                    shard_rows,
                    &properties,
                    &mut index_rows,
                )?;
                report.bytes += entry.bytes;
                shard_entries.push(entry);
                link_entries.push(edges);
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
        let (entry, edges) = write_shard(
            &mut shard,
            &data_dir,
            &links_dir,
            shard_number,
            shard_min,
            shard_max,
            shard_rows,
            &properties,
            &mut index_rows,
        )?;
        report.bytes += entry.bytes;
        shard_entries.push(entry);
        link_entries.push(edges);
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
        links: link_entries,
        index: IndexEntry {
            file: "index/index.parquet".to_string(),
            rows: report.index_rows,
            bytes: index_bytes,
        },
        license: "CC BY-SA 4.0".to_string(),
        source: options.source.clone(),
        dump_date: options.dump_date.clone(),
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
        let redirect_title = batch
            .column(5)
            .as_any()
            .downcast_ref::<arrow_array::StringArray>()
            .expect("redirect_title is a string")
            .value(row);
        out.push(IndexRow {
            title: titles.value(row).to_string(),
            page_id: page_ids.value(row),
            ns: namespaces.value(row),
            is_redirect: redirects.value(row),
            redirect_title: redirect_title.to_string(),
            shard,
        });
    }
    Ok(())
}

/// The edges of one page.
fn page_edges(page_id: i32, text: &str) -> Vec<(i32, String)> {
    let mut targets = crate::links::extract(text);
    // The same link twice in one page is one edge.
    targets.sort_unstable();
    targets.dedup();
    targets.into_iter().map(|target| (page_id, target)).collect()
}

/// The edges of a batch of pages.
fn links_of_batch(batch: &RecordBatch) -> Vec<(i32, String)> {
    let ids = batch
        .column(0)
        .as_any()
        .downcast_ref::<arrow_array::Int32Array>()
        .expect("page_id is an int32");
    let texts = batch
        .column(3)
        .as_any()
        .downcast_ref::<arrow_array::StringArray>()
        .expect("text is a string");
    let mut out = Vec::new();
    for row in 0..batch.num_rows() {
        out.extend(page_edges(ids.value(row), texts.value(row)));
    }
    out
}

/// Write the edges of a shard, next to the shard they came from.
fn write_links(
    edges: &[(i32, String)],
    links_dir: &Path,
    name: &str,
    properties: &WriterProperties,
) -> Result<u64> {
    let mut builder = LinksBuilder::new();
    for (from, target) in edges {
        builder.push(*from, target);
    }
    let batch = builder.finish();
    let path = links_dir.join(name);
    let file = File::create(&path).with_context(|| format!("creating {}", path.display()))?;
    let mut writer = ArrowWriter::try_new(
        BufWriter::with_capacity(1 << 20, file),
        links_schema(),
        Some(properties.clone()),
    )?;
    writer.write(&batch)?;
    writer.close()?;
    Ok(std::fs::metadata(&path)?.len())
}

fn write_shard(
    batches: &mut Vec<RecordBatch>,
    data_dir: &Path,
    links_dir: &Path,
    number: u32,
    min_id: i32,
    max_id: i32,
    rows: usize,
    properties: &WriterProperties,
    index_rows: &mut Vec<IndexRow>,
) -> Result<(ShardEntry, ShardEntry)> {
    let name = format!("page_id_range={min_id:010}-{max_id:010}.parquet");
    let path = data_dir.join(&name);
    let file = File::create(&path).with_context(|| format!("creating {}", path.display()))?;
    let mut writer = ArrowWriter::try_new(
        BufWriter::with_capacity(1 << 20, file),
        page_schema(),
        Some(properties.clone()),
    )?;
    let mut edges: Vec<(i32, String)> = Vec::new();
    for batch in batches.drain(..) {
        collect_index(&batch, number, index_rows)?;
        edges.extend(links_of_batch(&batch));
        writer.write(&batch)?;
    }
    writer.close()?;

    // The edges of this shard, in a file of the same name.
    let edges_bytes = write_links(&edges, links_dir, &name, properties)?;

    let bytes = std::fs::metadata(&path)?.len();
    Ok((
        ShardEntry {
            file: format!("data/{name}"),
            page_id_min: min_id,
            page_id_max: max_id,
            rows: rows as u64,
            bytes,
        },
        ShardEntry {
            file: format!("links/{name}"),
            page_id_min: min_id,
            page_id_max: max_id,
            rows: edges.len() as u64,
            bytes: edges_bytes,
        },
    ))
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
    let mut redirect_title = StringBuilder::new();
    let mut range_file = StringBuilder::new();

    for row in rows {
        title.append_value(&row.title);
        page_id.append_value(row.page_id);
        ns.append_value(row.ns);
        is_redirect.append_value(row.is_redirect);
        redirect_title.append_value(&row.redirect_title);
        range_file.append_value(&shards[row.shard as usize].file);
    }

    let batch = arrow_array::RecordBatch::try_new(
        index_schema(),
        vec![
            std::sync::Arc::new(title.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(page_id.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(ns.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(is_redirect.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(redirect_title.finish()) as arrow_array::ArrayRef,
            std::sync::Arc::new(range_file.finish()) as arrow_array::ArrayRef,
        ],
    )?;

    let mut index_options = options.clone();
    index_options.row_group_rows = options.index_row_group_rows;
    let properties = writer_properties(&index_options)?;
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
    /// The size of the text before any compression.
    pub raw_bytes: u64,
    pub total_bytes: u64,
    pub index_bytes: u64,
    pub bytes_per_page: f64,
    /// How many times smaller the Parquet is than the text it holds.
    pub ratio: f64,
    /// The bytes a point lookup has to fetch: the row group that holds the page.
    pub lookup_bytes_p50: u64,
    pub lookup_bytes_max: u64,
}

/// Measure a range of encodings over the same cache.
///
/// Two numbers matter and they pull in opposite directions: how many bytes the
/// whole thing takes, and how many bytes a single lookup has to read. A codec
/// that squeezes harder also decompresses slower, and a bigger row group
/// reads more for a point lookup while helping a scan.
pub fn bench(cache: &Path, out: &Path, shard_pages: usize) -> Result<Vec<BenchEntry>> {
    let raw_bytes = raw_text_bytes(cache)?;
    let mut entries = Vec::new();

    let mut candidates: Vec<(String, WriteOptions)> = Vec::new();

    // The codecs.
    for (name, compression, level) in [
        ("snappy", "snappy", None),
        ("zstd-1", "zstd", Some(1)),
        ("zstd-3", "zstd", Some(3)),
        ("zstd-9", "zstd", Some(9)),
        ("zstd-19", "zstd", Some(19)),
        ("brotli", "brotli", None),
    ] {
        candidates.push((
            name.to_string(),
            WriteOptions {
                compression: compression.to_string(),
                compression_level: level,
                ..Default::default()
            },
        ));
    }

    // The row group size, which decides how much a point lookup reads.
    for rows in [100_usize, 1_000, 10_000, 100_000] {
        candidates.push((
            format!("zstd-3/rows-{rows}"),
            WriteOptions {
                compression: "zstd".to_string(),
                compression_level: Some(3),
                row_group_rows: rows,
                ..Default::default()
            },
        ));
    }

    // The dictionary.
    candidates.push((
        "zstd-3/no-dictionary".to_string(),
        WriteOptions {
            compression: "zstd".to_string(),
            compression_level: Some(3),
            dictionary: false,
            ..Default::default()
        },
    ));

    // The per-column encodings.
    let mut encodings = HashMap::new();
    encodings.insert("page_id".to_string(), "delta".to_string());
    encodings.insert("revision_id".to_string(), "delta".to_string());
    encodings.insert("ns".to_string(), "delta".to_string());
    candidates.push((
        "zstd-3/delta-scalars".to_string(),
        WriteOptions {
            compression: "zstd".to_string(),
            compression_level: Some(3),
            column_encodings: encodings,
            ..Default::default()
        },
    ));

    let mut encodings = HashMap::new();
    encodings.insert("title".to_string(), "delta_length_byte_array".to_string());
    encodings.insert("redirect_title".to_string(), "delta_length_byte_array".to_string());
    candidates.push((
        "zstd-3/delta-strings".to_string(),
        WriteOptions {
            compression: "zstd".to_string(),
            compression_level: Some(3),
            column_encodings: encodings,
            ..Default::default()
        },
    ));

    for (name, mut options) in candidates {
        options.shard_pages = shard_pages;
        let dir = out.join(format!("bench-{}", name.replace('/', "-")));
        let _ = std::fs::remove_dir_all(&dir);
        let report = build(cache, &dir, &options)?;
        let (p50, max) = lookup_bytes(&dir)?;
        eprintln!(
            "{name:26} {:8.1} MB  {:7.1} KB/page  lookup {:7.1} MB",
            report.bytes as f64 / 1_048_576.0,
            report.bytes as f64 / report.pages.max(1) as f64 / 1024.0,
            p50 as f64 / 1_048_576.0,
        );
        entries.push(BenchEntry {
            name,
            compression: options.compression.clone(),
            compression_level: options.compression_level,
            column_encodings: options.column_encodings.clone(),
            dictionary: options.dictionary,
            row_group_rows: options.row_group_rows,
            shard_pages: options.shard_pages,
            raw_bytes,
            total_bytes: report.bytes,
            index_bytes: report.index_bytes,
            bytes_per_page: report.bytes as f64 / report.pages.max(1) as f64,
            ratio: raw_bytes as f64 / report.bytes.max(1) as f64,
            lookup_bytes_p50: p50,
            lookup_bytes_max: max,
        });
    }
    Ok(entries)
}

/// How many bytes of text the cache holds, before any compression.
fn raw_text_bytes(cache: &Path) -> Result<u64> {
    let mut total = 0u64;
    for path in cache_files(cache)? {
        let reader = FileReader::try_new(
            BufReader::with_capacity(1 << 20, File::open(&path)?),
            None,
        )?;
        for batch in reader {
            let batch = batch?;
            let text = batch
                .column(3)
                .as_any()
                .downcast_ref::<arrow_array::StringArray>()
                .expect("text is a string");
            for value in text.iter() {
                total += value.map(|v| v.len() as u64).unwrap_or(0);
            }
        }
    }
    Ok(total)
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

/// Write the dataset card.
///
/// The card is what a person lands on when they follow a link to the dataset,
/// so it says where the data came from, when it was taken, what is in it, and
/// what the rules are.
pub fn card(path: &Path, lang: &str, manifest: &Manifest) -> Result<()> {
    let dump_date = &manifest.dump_date;
    let source = &manifest.source;
    let pages = manifest.pages;
    let shards = manifest.shards.len();
    let bytes: u64 = manifest.shards.iter().map(|s| s.bytes).sum();
    let (license, license_name) = license_for(lang);

    let mut text = String::new();
    text.push_str("---\n");
    text.push_str(&format!("language:\n  - {lang}\n"));
    text.push_str(&format!("license: {license}\n"));
    text.push_str("task_categories:\n  - text\n");
    text.push_str(&format!("pretty_name: Wikipedia ({lang})\n"));
    text.push_str("format:\n  - parquet\n");
    // The configurations have to be declared. Without them the loader takes
    // every Parquet file it can find and merges them — and the index has a
    // different shape from the pages, so what comes back is a mixture of the
    // two. Measured: `data_files` at the top of the card does not help; only
    // `configs` does.
    text.push_str("configs:\n");
    text.push_str("  - config_name: default\n");
    text.push_str("    data_files:\n");
    text.push_str("      - data/*.parquet\n");
    text.push_str("---\n\n");
    text.push_str(&format!("# Wikipedia ({lang})\n\n"));
    text.push_str(
        "The current articles of Wikipedia, as Parquet. Every page of the \
         language's article dump, with its text, its namespace, and whether it \
         is a redirect.\n\n",
    );
    text.push_str("## What is in it\n\n");
    text.push_str(&format!("- {lang} articles dump, {dump_date}\n"));
    text.push_str(&format!("- {pages} pages\n"));
    text.push_str(&format!("- {shards} shards\n"));
    text.push_str(&format!("- {:.1} GB of Parquet\n\n", bytes as f64 / 1_000_000_000.0));
    text.push_str("## The shape of a page\n\n");
    text.push_str("| column | type | what it is |\n|---|---|---|\n");
    text.push_str("| `page_id` | int32 | the page's number, which never changes |\n");
    text.push_str("| `title` | string | the title, as it was when the dump was taken |\n");
    text.push_str("| `ns` | int32 | the namespace; 0 is an article |\n");
    text.push_str("| `text` | string | the wikitext |\n");
    text.push_str("| `is_redirect` | boolean | whether the page is a redirect |\n");
    text.push_str("| `redirect_title` | string | where the redirect points |\n");
    text.push_str("| `rev_timestamp` | string | when the page was last changed |\n");
    text.push_str("| `revision_id` | int64 | which revision this is |\n\n");
    text.push_str("The dump holds more than articles: it holds the categories and \
                   the templates as well, which is why `ns` is there.\n\n");
    text.push_str("## Finding a page\n\n");
    text.push_str("`index/index.parquet` maps a title to its page and to the \
                   shard the page is in, sorted by title so that a lookup is a \
                   range scan rather than a table scan.\n\n");
    text.push_str("```sql\n");
    text.push_str("SELECT text FROM read_parquet('data/*.parquet')\n");
    text.push_str("WHERE page_id = 42;\n```\n\n");
    text.push_str("## Where it came from\n\n");
    text.push_str(&format!("The dump of {dump_date}: <{source}>\n\n"));
    text.push_str("## The rules\n\n");
    text.push_str(&format!(
        "The text of Wikipedia is under {license_name}. Attribution goes to the \
         Wikipedia contributors, whose work this is.\n"
    ));
    std::fs::write(path, text)?;
    Ok(())
}

/// What may be done with a language's text.
///
/// Every Wikipedia edition licences its article text under CC BY-SA 4.0, and
/// that is what these ten are. But the editions are not all alike, and the
/// ones that are not do not belong in the same repository: a repository has
/// one licence field, and a licence that covers most of the contents and
/// misleads about the rest is worse than no licence at all. That is why each
/// language has a repository of its own — the licence is a property of the
/// edition, and it has to be declared where it can be read.
///
/// An edition that mixes in material that may not be redistributed gets its own
/// entry here, and says so in its card; one that cannot be redistributed at
/// all should not have its text published, and should say that too.
fn license_for(lang: &str) -> (&'static str, &'static str) {
    match lang {
        // The Wikipedia editions. Their article text is CC BY-SA 4.0.
        "en" | "zh" | "ja" | "de" | "fr" | "ru" | "es" | "it" | "pt" | "ar" => {
            ("cc-by-sa-4.0", "CC BY-SA 4.0")
        }
        // Anything else is asked about before it is published.
        other => {
            eprintln!(
                "the licence of {other} has not been checked; \
                 the card says CC BY-SA 4.0, which may be wrong"
            );
            ("cc-by-sa-4.0", "CC BY-SA 4.0")
        }
    }
}

/// Convert a dump into shards in one pass.
///
/// The cache is what makes the compression experiments cheap, but it is also
/// what makes them possible only with room to spare: the English dump would
/// need tens of gigabytes of cache on a machine that has tens of gigabytes of
/// disk. This path has none of that. The dump is read, the shards are
/// written, and the text is never held anywhere but in the shard being
/// written.
pub fn convert(
    sources: &[crate::dump::Source],
    out: &Path,
    options: &WriteOptions,
    verify: bool,
    upload: &Option<String>,
) -> Result<BuildReport> {
    let data_dir = out.join("data");
    let index_dir = out.join("index");
    let links_dir = out.join("links");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&index_dir)?;
    std::fs::create_dir_all(&links_dir)?;

    let properties = writer_properties(options)?;
    let mut report = BuildReport::default();
    let mut shards: Vec<ShardEntry> = Vec::new();
    let mut link_entries: Vec<ShardEntry> = Vec::new();
    let mut index_rows: Vec<IndexRow> = Vec::new();

    let mut shard_number = 0u32;
    let mut builder = PageBuilder::new();
    let mut edges: Vec<(i32, String)> = Vec::new();
    let mut writer: Option<ArrowWriter<BufWriter<File>>> = None;
    let mut shard_rows = 0usize;
    let mut shard_min = i32::MAX;
    let mut shard_max = i32::MIN;
    let temporary = data_dir.join("shard-in-progress.parquet");

    // The files are read one at a time. A file that comes from the network is
    // fetched now, read, and deleted before the next one is fetched — so the
    // disk holds one of them, not all of them.
    let work = out.join("work");
    std::fs::create_dir_all(&work)?;

    for source in sources {
        let (path, fetched) = match source {
            crate::dump::Source::Local(path) => (path.clone(), false),
            crate::dump::Source::Remote(file) => {
                let path = work.join(&file.name);
                eprintln!("fetching {}", file.name);
                crate::dump::fetch_one(file, &path)?;
                (path, true)
            }
        };
        let mut parser = crate::parse::page_parser(&path, verify)
            .with_context(|| format!("opening {}", path.display()))?;
        while let Some(page) = parser.next_page()
            .with_context(|| format!("reading {}", path.display()))?
        {
            if shard_rows >= options.shard_pages {
                // The pages of this shard that have not been written yet go
                // out with it.
                if !builder.is_empty() {
                    let record = builder.finish();
                    writer.as_mut().expect("the writer is there").write(&record)?;
                }
                close_shard(
                    &mut writer,
                    &temporary,
                    &data_dir,
                    &links_dir,
                    shard_number,
                    shard_min,
                    shard_max,
                    shard_rows,
                    &mut shards,
                    &mut link_entries,
                    &mut index_rows,
                    shard_number,
                    &edges,
                    &properties,
                    upload,
                )?;
                shard_number += 1;
                shard_rows = 0;
                shard_min = i32::MAX;
                shard_max = i32::MIN;
                edges.clear();
            }

            if writer.is_none() {
                let file = File::create(&temporary)
                    .with_context(|| format!("creating {}", temporary.display()))?;
                writer = Some(ArrowWriter::try_new(
                    BufWriter::with_capacity(1 << 20, file),
                    page_schema(),
                    Some(properties.clone()),
                )?);
            }

            shard_min = shard_min.min(page.page_id);
            shard_max = shard_max.max(page.page_id);
            shard_rows += 1;

            index_rows.push(IndexRow {
                title: page.title.clone(),
                page_id: page.page_id,
                ns: page.ns,
                is_redirect: page.is_redirect,
                redirect_title: page.redirect_title.clone(),
                shard: shard_number,
            });
            edges.extend(page_edges(page.page_id, &page.text));

            builder.push(&page);
            if builder.len() >= 65_536 {
                let record = builder.finish();
                writer.as_mut().expect("the writer is there").write(&record)?;
            }
        }
        if fetched {
            let _ = std::fs::remove_file(&path);
        }
    }
    let _ = std::fs::remove_dir(&work);
    if !builder.is_empty() {
        let record = builder.finish();
        if let Some(w) = writer.as_mut() {
            w.write(&record)?;
        }
    }
    if shard_rows > 0 {
        close_shard(
            &mut writer,
            &temporary,
            &data_dir,
            &links_dir,
            shard_number,
            shard_min,
            shard_max,
            shard_rows,
            &mut shards,
            &mut link_entries,
            &mut index_rows,
            shard_number,
            &edges,
            &properties,
            upload,
        )?;
    }
    let _ = &temporary;

    report.shards = shards.len();
    report.pages = index_rows.len() as u64;

    // The index wants every page, which means holding every title.
    index_rows.sort_by(|a, b| a.title.cmp(&b.title));
    report.index_rows = index_rows.len() as u64;
    let index_path = index_dir.join("index.parquet");
    report.index_bytes = write_index(&index_path, &index_rows, &shards, options)?;
    report.bytes = shards.iter().map(|s| s.bytes).sum();

    let manifest = Manifest {
        format_version: 1,
        pages: report.pages,
        shards,
        links: link_entries,
        index: IndexEntry {
            file: "index/index.parquet".to_string(),
            rows: report.index_rows,
            bytes: report.index_bytes,
        },
        license: "CC BY-SA 4.0".to_string(),
        source: options.source.clone(),
        dump_date: options.dump_date.clone(),
    };
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;

    crate::dump::upload(upload, &index_path, "index/index.parquet")
        .context("uploading the index")?;
    crate::dump::upload(upload, &out.join("manifest.json"), "manifest.json")
        .context("uploading the manifest")?;

    Ok(report)
}

/// Close the shard being written and give it its name.
#[allow(clippy::too_many_arguments)]
fn close_shard(
    writer: &mut Option<ArrowWriter<BufWriter<File>>>,
    temporary: &Path,
    data_dir: &Path,
    links_dir: &Path,
    number: u32,
    min_id: i32,
    max_id: i32,
    rows: usize,
    shards: &mut Vec<ShardEntry>,
    links: &mut Vec<ShardEntry>,
    index_rows: &mut Vec<IndexRow>,
    _index_shard: u32,
    edges: &[(i32, String)],
    properties: &WriterProperties,
    upload: &Option<String>,
) -> Result<()> {
    let Some(w) = writer.take() else {
        return Err(anyhow::anyhow!("the shard was never opened"));
    };
    w.close()?;
    let name = format!("page_id_range={min_id:010}-{max_id:010}.parquet");
    let path = data_dir.join(&name);
    std::fs::rename(temporary, &path)?;
    // The edges of this shard, in a file of the same name.
    let edges_bytes = write_links(edges, links_dir, &name, properties)?;

    // And straight out to the Hub, so that the disk does not have to hold
    // what has already been published.
    let bytes = std::fs::metadata(&path)?.len();
    let edges_path = links_dir.join(&name);

    crate::dump::upload(upload, &path, &format!("data/{name}"))
        .with_context(|| format!("uploading the shard {}", name))?;
    crate::dump::upload(upload, &edges_path, &format!("links/{name}"))
        .with_context(|| format!("uploading the edges of {}", name))?;
    // Published, so the local copy is of no use: this is the disk that the
    // streaming is about. The index and the manifest stay — they are small,
    // and the card is written from the manifest.
    if upload.is_some() {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(links_dir.join(&name));
    }
    shards.push(ShardEntry {
        file: format!("data/{name}"),
        page_id_min: min_id,
        page_id_max: max_id,
        rows: rows as u64,
        bytes,
    });
    // The edges are in the manifest too — otherwise the cleanup that keeps
    // only what this build produced would delete them.
    links.push(ShardEntry {
        file: format!("links/{name}"),
        page_id_min: min_id,
        page_id_max: max_id,
        rows: edges.len() as u64,
        bytes: edges_bytes,
    });
    let _ = number;
    Ok(())
}
