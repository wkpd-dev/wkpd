//! Finding a dump on Wikimedia's servers.
//!
//! Two things have to be got right. The date has to be the newest dump that
//! is *finished* — the dump for the current month is still being written
//! while the workflow runs, and half of it is worse than none of it. And the
//! files have to be the split ones, because each is an independent document
//! and can be read on its own.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// One file of a dump.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DumpFile {
    /// The name on the server.
    pub name: String,
    /// The URL to fetch it from.
    pub url: String,
    /// How many bytes it is.
    pub size: u64,
}

/// A dump, and where to get it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dump {
    pub lang: String,
    /// The date of the dump, as `YYYYMMDD`.
    pub date: String,
    /// The directory the files live in.
    pub base_url: String,
    /// The source page of the whole article set.
    pub source: String,
    /// The article files, in the order they should be read.
    pub files: Vec<DumpFile>,
}

/// The site a language's dumps live on.
fn site(lang: &str) -> String {
    // Japanese is "jawiki" and everything else is the language code with
    // "wiki" on the end.
    if lang == "ja" {
        "jawiki".to_string()
    } else {
        format!("{lang}wiki")
    }
}

fn get(url: &str) -> Result<String> {
    let mut response = ureq::get(url)
        .call()
        .with_context(|| format!("fetching {url}"))?;
    let mut body = response.into_body();
    body.read_to_string()
        .with_context(|| format!("reading {url}"))
}

/// The newest dump of a language that is finished.
pub fn latest_complete(lang: &str) -> Result<Dump> {
    let site = site(lang);
    let root = format!("https://dumps.wikimedia.org/{site}");

    // The dates the server has, newest first.
    let listing = get(&root)?;
    let mut dates: Vec<String> = listing
        .split("href=\"")
        .filter_map(|chunk| {
            let digits: String = chunk.chars().take(8).collect();
            if digits.len() == 8 && digits.chars().all(|c| c.is_ascii_digit()) {
                chunk.get(8..9).filter(|c| *c == "/").map(|_| digits)
            } else {
                None
            }
        })
        .collect();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.dedup();
    if dates.is_empty() {
        bail!("no dumps of {lang} at {root}");
    }

    for date in dates {
        let base_url = format!("{root}/{date}");
        let Some(files) = split_files(&base_url, &site, &date)? else {
            continue;
        };
        // The dump for the current month is still being written; the listing
        // shows the files as they are finished, so a file that is there is
        // there, but the job that makes them has to be done.
        if !job_is_done(&base_url)? {
            eprintln!("{lang} {date} is not finished yet, looking further back");
            continue;
        }
        return Ok(Dump {
            lang: lang.to_string(),
            date,
            source: format!("{base_url}/"),
            base_url,
            files,
        });
    }

    bail!("no finished dump of {lang}")
}

/// The article files of a dump, in page id order.
///
/// The listing is a list of `<a href="…">name</a> size unit`, so the size
/// sits after the link text, not after the href.
fn split_files(base_url: &str, site: &str, date: &str) -> Result<Option<Vec<DumpFile>>> {
    let listing = get(base_url)?;
    let mut files: Vec<DumpFile> = Vec::new();
    let mut rest = listing.as_str();

    // The listing is a list of `<a href="…">name</a> size unit`. Every
    // offset below is an index into `rest`, so that the walk advances.
    let mut cursor = 0usize;
    while let Some(offset) = rest[cursor..].find("<a href=\"") {
        let anchor = cursor + offset;
        let text_start = anchor + 9; // the length of `<a href="`
        let Some(href_end) = rest[text_start..].find('"') else { break };
        let href = &rest[text_start..text_start + href_end];

        let Some(tag_end) = rest[text_start..].find("</a>") else { break };
        let tag_end = text_start + tag_end;

        let size_start = tag_end + 4;
        let line_end = rest[size_start..]
            .find('\n')
            .map(|i| size_start + i)
            .unwrap_or(rest.len());
        // The size is written as a number and a unit, e.g. `305.1 MB`.
        let mut tokens = rest[size_start..line_end].split_whitespace();
        let size = match (tokens.next(), tokens.next()) {
            (Some(number), Some(unit)) => parse_size(&format!("{number} {unit}")),
            (Some(number), None) => parse_size(number),
            _ => None,
        }
        .unwrap_or(0);

        // Only the article dump is wanted. The listing also holds the metadata
        // dumps and the index files, and their names are similar enough to be
        // worth being exact about.
        if href.ends_with(".bz2")
            && href.contains("pages-articles-multistream")
            && href.contains(".xml-p")
        {
            let name = href.rsplit('/').next().unwrap_or(href).to_string();
            let _ = (site, date);
            files.push(DumpFile {
                name: name.clone(),
                url: format!("{base_url}/{name}"),
                size,
            });
        }
        cursor = line_end.max(tag_end + 4);
    }

    if files.is_empty() {
        return Ok(None);
    }

    // Order by the first page id in the name, which is the order the pages
    // come in.
    files.sort_by_key(|file| {
        file.name
            .split(".xml-p")
            .nth(1)
            .and_then(|rest| rest.split('p').next())
            .and_then(|id| id.parse::<u64>().ok())
            .unwrap_or(0)
    });
    Ok(Some(files))
}

/// Whether the job that makes the article dump has finished.
fn job_is_done(base_url: &str) -> Result<bool> {
    let status = get(&format!("{base_url}/dumpstatus.json"))?;
    let Some(at) = status.find("articlesmultistreamdumprecombine") else {
        // The job is not listed at all: there is no article dump here.
        return Ok(false);
    };
    let window = &status[at..(at + 400).min(status.len())];
    Ok(window.contains("\"status\": \"done\""))
}

/// The size in the listing, which is written as `287.0M`, `1.2G` or a count.
fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    // A count with no unit is a count.
    let Some(split) = text.find(|c: char| !c.is_ascii_digit() && c != '.') else {
        return text.parse::<u64>().ok();
    };
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    // The unit is followed by the rest of the HTML, so only its letters are
    // taken.
    let unit: String = unit
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let multiplier = match unit.as_str() {
        "K" | "KB" => 1024.0,
        "M" | "MB" => 1024.0 * 1024.0,
        "G" | "GB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    Some((number * multiplier) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_size() {
        assert_eq!(parse_size("287.0M"), Some(287 * 1024 * 1024));
        assert_eq!(parse_size("1.2G"), Some((1.2 * 1024.0 * 1024.0 * 1024.0) as u64));
        assert_eq!(parse_size("681"), Some(681));
        assert_eq!(parse_size("681 MB"), Some(681 * 1024 * 1024));
    }

    #[test]
    fn knows_where_a_language_lives() {
        assert_eq!(site("en"), "enwiki");
        assert_eq!(site("zh"), "zhwiki");
        assert_eq!(site("ja"), "jawiki");
    }
}

/// Fetch the files of a dump.
///
/// The files are fetched several at a time, because one connection to
/// Wikimedia is not enough to make any progress worth the name. Each file is
/// checked against the length the server promised, and a file that arrives
/// short is fetched again.
/// Fetch one file of a dump.
pub fn fetch_one(file: &DumpFile, target: &Path) -> Result<()> {
    let mut last = String::new();
    for attempt in 1..=5 {
        match try_fetch(file, target) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last = error.to_string();
                eprintln!("{}: {last}", file.name);
                std::thread::sleep(std::time::Duration::from_secs(10 * attempt));
            }
        }
    }
    bail!("{last}")
}

/// Fetch one file, once.
fn try_fetch(file: &DumpFile, target: &Path) -> Result<()> {
    use std::io::Write;

    let response = agent()
        .get(&file.url)
        .call()
        .map_err(|error| anyhow::anyhow!("{}", describe(error)))?;

    let mut body = response.into_body();
    let exact = body.content_length();
    let mut reader = body.as_reader();
    let mut file_on_disk = std::fs::File::create(target)
        .with_context(|| format!("creating {}", target.display()))?;
    let written = std::io::copy(&mut reader, &mut file_on_disk)?;
    file_on_disk.flush()?;

    if let Some(exact) = exact {
        if exact == written {
            return Ok(());
        }
        bail!("got {written} of {exact} bytes");
    }
    if file.size == 0 || (written as f64 - file.size as f64).abs() <= file.size as f64 * 0.01 {
        return Ok(());
    }
    bail!("got {written} bytes, expected about {}", file.size)
}

/// The HTTP client the downloads use.
fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_per_read(Some(std::time::Duration::from_secs(180)))
        .timeout_connect(Some(std::time::Duration::from_secs(30)))
        .build();
    ureq::Agent::new_with_config(config)
}

/// What the server said, in words.
fn describe(error: ureq::Error) -> String {
    match &error {
        ureq::Error::StatusCode(code) => format!("the server said {code}"),
        other => other.to_string(),
    }
}

pub fn fetch(dump: &Dump, out: &Path, parallel: usize) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(parallel.max(1))
        .build()
        .context("building the download pool")?;

    let failures: Vec<String> = pool.install(|| {
        dump.files
            .par_iter()
            .filter_map(|file| {
                let target = out.join(&file.name);
                match fetch_one(file, &target) {
                    Ok(()) => None,
                    Err(error) => Some(format!("{}: {error}", file.name)),
                }
            })
            .collect()
    });

    if !failures.is_empty() {
        bail!(
            "{} of {} files could not be fetched:\n{}",
            failures.len(),
            dump.files.len(),
            failures.join("\n")
        );
    }
    Ok(())
}


/// Where a file of pages comes from.
#[derive(Debug, Clone)]
pub enum Source {
    /// A file that is already on this machine.
    Local(PathBuf),
    /// A file of a dump, to be fetched when it is needed.
    Remote(DumpFile),
}

/// Run the upload command on a file that has just been written.
///
/// The command is run through a shell with two arguments: the file's path here,
/// and the path it should have in the repository. So
/// `--upload-cmd "hf upload wkpd-dev/wkp-zh --repo-type=dataset"` uploads one
/// file per call.
///
/// **One file per call means one commit per file.** That is the price of
/// streaming: the file is uploaded and deleted before the next one is made,
/// so the disk only ever holds one of them.
pub fn upload(command: &Option<String>, local: &Path, in_repo: &str) -> Result<()> {
    let Some(command) = command else {
        return Ok(());
    };
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(&format!("{command} \"$1\" \"$2\""))
        .arg("wkpd-upload")
        .arg(local)
        .arg(in_repo)
        .status()
        .with_context(|| format!("running {command}"))?;
    if !status.success() {
        bail!("{command} failed: {status}");
    }
    Ok(())
}
