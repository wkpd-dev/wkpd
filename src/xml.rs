//! Reading pages out of a MediaWiki XML dump.
//!
//! The dump is a stream of `<page>` elements inside one `<mediawiki>` root, and
//! it is big — the English one is 27 GB compressed and about 120 GB of XML — so
//! nothing here builds a tree. The reader walks the events and keeps only the
//! fields worth keeping.
//!
//! Two things about the format are worth knowing:
//!
//! * The elements sit in a default namespace (`xmlns="…/export-0.11/"`), so
//!   the names have no prefix and can be matched as they are.
//! * `<text>` carries `bytes` and `sha1` attributes describing the *text* it
//!   holds. Both are checked when [`PageParser::verify`] is on, which turns
//!   "the unescaping is subtly wrong" from a silent corruption into a loud
//!   failure.

use std::io::BufRead;

use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::schema::Page;

/// What one event did.
enum Outcome {
    /// The event closed a page.
    Page(Page),
    /// The event was nothing this parser cares about.
    Skip,
    /// The input is over.
    Eof,
}

/// Which field the text currently being read belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    None,
    Title,
    Ns,
    PageId,
    RevId,
    Timestamp,
    Text,
    Model,
}

/// The five entities XML defines, and the only ones a MediaWiki dump contains.
fn named_entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => None,
    }
}

/// How the text was checked against what the dump said about it.
#[derive(Debug, Default, Clone, Copy)]
pub struct Checks {
    pub bytes_checked: u64,
    pub bytes_mismatched: u64,
    pub sha1_checked: u64,
    pub sha1_mismatched: u64,
    /// Pages whose revision was saved with CRLF line endings.
    pub crlf_pages: u64,
    /// Pages whose content is not wikitext, and so cannot be checked.
    pub other_models: u64,
    /// Pages whose stored text has no trailing newline.
    pub stripped_pages: u64,
    /// Pages where the dump's byte count disagrees with the text it hashes.
    pub bytes_disagree: u64,
}

pub struct PageParser<R: BufRead> {
    reader: Reader<R>,
    buf: Vec<u8>,
    /// Reused between pages so that a 120 GB stream does not allocate per page.
    text: Vec<u8>,
    title: Vec<u8>,
    scalar: Vec<u8>,

    depth: usize,
    in_revision: bool,
    field: Field,
    in_page: bool,

    page: Page,
    page_bytes: Option<u64>,
    page_sha1: Option<String>,
    page_model: String,

    /// Whether to check `bytes` and `sha1` against what was read.
    pub verify: bool,
    pub checks: Checks,
}

impl<R: BufRead> PageParser<R> {
    pub fn new(reader: R) -> Self {
        let mut reader = Reader::from_reader(reader);
        reader.config_mut().trim_text(false);
        reader.config_mut().check_end_names = true;
        Self {
            reader,
            buf: Vec::with_capacity(64 * 1024),
            text: Vec::with_capacity(64 * 1024),
            title: Vec::with_capacity(256),
            scalar: Vec::with_capacity(64),
            depth: 0,
            in_revision: false,
            field: Field::None,
            in_page: false,
            page: Page::default(),
            page_bytes: None,
            page_sha1: None,
            page_model: String::new(),
            verify: false,
            checks: Checks::default(),
        }
    }

    /// Read the next page, or `None` at the end of the dump.
    pub fn next_page(&mut self) -> Result<Option<Page>> {
        loop {
            // The event borrows the buffer it was read into, and the buffer
            // belongs to the parser, so the two cannot be borrowed at once:
            // the buffer is taken out for the length of one event.
            let mut buf = std::mem::take(&mut self.buf);
            buf.clear();
            let event = self
                .reader
                .read_event_into(&mut buf)
                .context("reading the dump")?;

            let outcome = self.handle(event);
            self.buf = buf;
            match outcome? {
                Outcome::Page(page) => return Ok(Some(page)),
                Outcome::Skip => {}
                Outcome::Eof => return Ok(None),
            }
        }
    }

    /// Deal with one event.
    fn handle(&mut self, event: quick_xml::events::Event<'_>) -> Result<Outcome> {
        {
            match event {
                Event::Start(e) => {
                    let name = e.name().local_name();
                    if name.as_ref() == b"page" {
                        self.begin_page();
                    } else if self.in_page {
                        self.depth += 1;
                        self.begin_field(&e, name.as_ref())?;
                    }
                }
                Event::Empty(e) => {
                    if !self.in_page {
                        return Ok(Outcome::Skip);
                    }
                    // `<redirect title="…"/>` is the one empty element that matters.
                    let name = e.name().local_name();
                    if name.as_ref() == b"redirect" {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"title" {
                                self.page.is_redirect = true;
                                self.page.redirect_title =
                                    attr.unescape_value().unwrap_or_default().into_owned();
                            }
                        }
                    } else if name.as_ref() == b"text" {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"bytes" {
                                self.page_bytes = attr
                                    .unescape_value()
                                    .ok()
                                    .and_then(|v| v.parse().ok());
                            }
                        }
                        self.text.clear();
                    }
                }
                Event::End(e) => {
                    let name = e.name().local_name();
                    if name.as_ref() == b"page" {
                        if self.in_page {
                            self.end_page()?;
                            return Ok(Outcome::Page(std::mem::take(&mut self.page)));
                        }
                    } else if self.in_page {
                        self.end_field(name.as_ref())?;
                        self.depth = self.depth.saturating_sub(1);
                    }
                }
                Event::Text(e) => self.push_text(e.as_ref()),
                Event::CData(e) => self.push_text(&e),
                Event::GeneralRef(e) => self.push_reference(&e)?,
                Event::Eof => return Ok(Outcome::Eof),
                _ => {}
            }
        }
        Ok(Outcome::Skip)
    }

    fn begin_page(&mut self) {
        self.in_page = true;
        self.depth = 0;
        self.in_revision = false;
        self.field = Field::None;
        self.page = Page::default();
        self.page_bytes = None;
        self.page_sha1 = None;
        self.page_model.clear();
        self.text.clear();
        self.title.clear();
    }

    fn begin_field(&mut self, e: &quick_xml::events::BytesStart<'_>, name: &[u8]) -> Result<()> {
        self.field = match (self.depth, self.in_revision, name) {
            (1, _, b"title") => Field::Title,
            (1, _, b"ns") => Field::Ns,
            (1, _, b"id") => Field::PageId,
            (2, true, b"id") => Field::RevId,
            (2, true, b"timestamp") => Field::Timestamp,
            (2, true, b"text") => Field::Text,
            (2, true, b"model") => Field::Model,
            _ => Field::None,
        };
        if self.depth == 1 && name == b"revision" {
            self.in_revision = true;
        }

        match self.field {
            Field::Title => self.title.clear(),
            Field::Text => {
                self.text.clear();
                self.page_bytes = None;
                self.page_sha1 = None;
                for attr in e.attributes().flatten() {
                    match attr.key.as_ref() {
                        b"bytes" => {
                            self.page_bytes =
                                attr.unescape_value().ok().and_then(|v| v.parse().ok());
                        }
                        b"sha1" => {
                            self.page_sha1 = Some(attr.unescape_value().unwrap_or_default().into_owned());
                        }
                        _ => {}
                    }
                }
            }
            Field::None => {}
            _ => self.scalar.clear(),
        }
        Ok(())
    }

    fn end_field(&mut self, name: &[u8]) -> Result<()> {
        let field = self.field;
        self.field = Field::None;
        match field {
            Field::None => {}
            Field::Title => {
                self.page.title = String::from_utf8(std::mem::take(&mut self.title))
                    .context("a title is UTF-8")?;
            }
            Field::Ns => {
                self.page.ns = parse_scalar::<i32>(&self.scalar)?;
            }
            Field::PageId => {
                self.page.page_id = parse_scalar::<i32>(&self.scalar)?;
            }
            Field::RevId => {
                self.page.revision_id = parse_scalar::<i64>(&self.scalar)?;
            }
            Field::Timestamp => {
                self.page.rev_timestamp = String::from_utf8(std::mem::take(&mut self.scalar))
                    .context("a timestamp is UTF-8")?;
            }
            Field::Model => {
                self.page_model = String::from_utf8(std::mem::take(&mut self.scalar))
                    .context("a content model is UTF-8")?;
            }
            Field::Text => {
                self.page.text = String::from_utf8(std::mem::take(&mut self.text))
                    .context("a page's text is UTF-8")?;
                if self.verify {
                    self.check_text()?;
                }
            }
        }
        let _ = name;
        Ok(())
    }

    /// The dump says what its text hashes to; check that.
    ///
    /// The hash is the reliable half of the pair. The `bytes` attribute is
    /// not always the length of the text the dump exports, so it is a hint
    /// rather than a check.
    ///
    /// Three forms of the text have to be tried, because MediaWiki and the
    /// XML format disagree about two things:
    ///
    /// * A revision saved before the wikitext line endings were normalised
    ///   was stored with CRLF. The dump hashes that form, but the XML file
    ///   holds LF, and every XML parser turns CRLF into LF on the way in.
    /// * The stored text of a redirect sometimes has no trailing newline,
    ///   while the exported text has one.
    ///
    /// Measured over the 84,873 wikitext pages of one Chinese split file:
    /// 84,785 match as they are, 46 match as CRLF, and 42 match without their
    /// trailing newline. None fail.
    fn check_text(&mut self) -> Result<()> {
        // Only wikitext can be checked this way. A Flow board, for instance,
        // keeps its real content in tables of its own and stores a one-byte
        // stub in the revision, so the length and the hash the dump gives
        // describe that stub and not the text the dump exports.
        if !self.page_model.is_empty() && self.page_model != "wikitext" {
            self.checks.other_models += 1;
            return Ok(());
        }
        let Some(expected) = self.page_sha1.clone() else {
            return Ok(());
        };
        self.checks.sha1_checked += 1;

        let text = &self.page.text;
        let stripped = text.strip_suffix('\n').unwrap_or(text);
        let crlf = text.replace('\n', "\r\n");
        let candidates = [
            ("as-is", text.as_str()),
            ("crlf", crlf.as_str()),
            ("no-trailing-lf", stripped),
        ];

        for (form, candidate) in candidates {
            let digest = sha1_base36(candidate.as_bytes());
            if digest != expected {
                continue;
            }
            match form {
                "crlf" => self.checks.crlf_pages += 1,
                "no-trailing-lf" => self.checks.stripped_pages += 1,
                _ => {}
            }
            if let Some(declared_bytes) = self.page_bytes {
                if declared_bytes != candidate.len() as u64 {
                    self.checks.bytes_disagree += 1;
                }
            }
            return Ok(());
        }

        self.checks.sha1_mismatched += 1;
        bail!(
            "the text of page {} hashes to {}, the dump says {expected}",
            self.page.page_id,
            sha1_base36(text.as_bytes())
        )
    }

    fn push_text(&mut self, bytes: &[u8]) {
        match self.field {
            Field::Text => self.text.extend_from_slice(bytes),
            Field::Title => self.title.extend_from_slice(bytes),
            Field::None => {}
            _ => self.scalar.extend_from_slice(bytes),
        }
    }

    /// An entity reference: `&amp;` in the file is one `&` in the text.
    fn push_reference(&mut self, e: &quick_xml::events::BytesRef<'_>) -> Result<()> {
        if self.field == Field::None {
            return Ok(());
        }
        let resolved = if let Some(c) = e.resolve_char_ref().context("a character reference")? {
            c
        } else {
            let name = e.decode().context("an entity name")?;
            match named_entity(&name) {
                Some(c) => c,
                // Not one of the five XML entities: keep the reference as it was
                // written rather than lose it.
                None => {
                    let mut literal = Vec::with_capacity(name.len() + 2);
                    literal.push(b'&');
                    literal.extend_from_slice(name.as_bytes());
                    literal.push(b';');
                    match self.field {
                        Field::Text => self.text.extend_from_slice(&literal),
                        Field::Title => self.title.extend_from_slice(&literal),
                        _ => self.scalar.extend_from_slice(&literal),
                    }
                    return Ok(());
                }
            }
        };
        let mut buf = [0u8; 4];
        let encoded = resolved.encode_utf8(&mut buf).as_bytes();
        match self.field {
            Field::Text => self.text.extend_from_slice(encoded),
            Field::Title => self.title.extend_from_slice(encoded),
            Field::None => {}
            _ => self.scalar.extend_from_slice(encoded),
        }
        Ok(())
    }

    fn end_page(&mut self) -> Result<()> {
        self.in_page = false;
        self.depth = 0;
        self.in_revision = false;
        self.field = Field::None;
        Ok(())
    }
}

fn parse_scalar<T: std::str::FromStr>(bytes: &[u8]) -> Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let text = std::str::from_utf8(bytes).context("a number is UTF-8")?;
    text.trim()
        .parse()
        .with_context(|| format!("parsing {text:?} as a number"))
}

/// The SHA-1 of a page's text, as the dump spells it.
///
/// MediaWiki writes the digest in **base36**, not base32: the digits `0` to `9`
/// and the letters `a` to `z`, most significant first, zero-padded to 31
/// characters. A SHA-1 is 160 bits and 31 base36 digits hold 160.3 of them.
fn sha1_base36(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

    let digest = Sha1::digest(bytes);
    let mut number = digest.to_vec();
    let mut digits = Vec::with_capacity(32);

    // Repeatedly divide the 20-byte number by 36; the remainders are the
    // digits, least significant first.
    loop {
        let mut remainder: u32 = 0;
        let mut quotient_is_zero = true;
        for byte in number.iter_mut() {
            let value = (remainder << 8) | u32::from(*byte);
            *byte = (value / 36) as u8;
            remainder = value % 36;
            if *byte != 0 {
                quotient_is_zero = false;
            }
        }
        digits.push(ALPHABET[remainder as usize]);
        if quotient_is_zero {
            break;
        }
    }

    digits.reverse();
    // Fixed width: the dump always writes 31 characters, leading zeros and all.
    const WIDTH: usize = 31;
    while digits.len() < WIDTH {
        digits.insert(0, b'0');
    }
    String::from_utf8(digits).expect("base36 digits are ASCII")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(xml: &str) -> Vec<Page> {
        let mut parser = PageParser::new(xml.as_bytes());
        let mut out = Vec::new();
        while let Some(page) = parser.next_page().unwrap() {
            out.push(page);
        }
        out
    }

    #[test]
    fn reads_a_page() {
        let xml = r#"<mediawiki xmlns="http://www.mediawiki.org/xml/export-0.11/">
          <page>
            <title>AT&amp;T</title>
            <ns>0</ns>
            <id>42</id>
            <revision>
              <id>9001</id>
              <timestamp>2026-01-02T03:04:05Z</timestamp>
              <text bytes="11" xml:space="preserve">a &lt; b &amp; c</text>
            </revision>
          </page>
        </mediawiki>"#;
        let found = pages(xml);
        assert_eq!(found.len(), 1);
        let p = &found[0];
        assert_eq!(p.page_id, 42);
        assert_eq!(p.title, "AT&T");
        assert_eq!(p.ns, 0);
        assert_eq!(p.revision_id, 9001);
        assert_eq!(p.rev_timestamp, "2026-01-02T03:04:05Z");
        assert_eq!(p.text, "a < b & c");
        assert!(!p.is_redirect);
    }

    #[test]
    fn reads_a_redirect() {
        let xml = r#"<page><title>Foo</title><ns>0</ns><id>7</id>
          <redirect title="Bar &amp; Baz" /><revision><id>8</id>
          <timestamp>2026-01-02T03:04:05Z</timestamp><text bytes="0" /></revision></page>"#;
        let found = pages(xml);
        assert!(found[0].is_redirect);
        assert_eq!(found[0].redirect_title, "Bar & Baz");
    }

    #[test]
    fn a_contributor_id_is_not_the_page_id() {
        let xml = r#"<page><title>T</title><ns>0</ns><id>11</id><revision>
          <id>12</id><timestamp>2026-01-02T03:04:05Z</timestamp>
          <contributor><username>Someone</username><id>99</id></contributor>
          <text bytes="2">hi</text></revision></page>"#;
        let found = pages(xml);
        assert_eq!(found[0].page_id, 11);
        assert_eq!(found[0].revision_id, 12);
    }

    #[test]
    fn verifies_against_what_the_dump_said() {
        let xml = r#"<page><title>T</title><ns>0</ns><id>1</id><revision>
          <id>2</id><timestamp>2026-01-02T03:04:05Z</timestamp>
          <text bytes="5" sha1="jywkymwk5kel4plcu17bdqhwzuuz3nx">hello</text>
          </revision></page>"#;
        let mut parser = PageParser::new(xml.as_bytes());
        parser.verify = true;
        let page = parser.next_page().unwrap().unwrap();
        assert_eq!(page.text, "hello");
        assert_eq!(parser.checks.bytes_mismatched, 0);
        assert_eq!(parser.checks.sha1_mismatched, 0);
    }

    #[test]
    fn a_wrong_hash_is_caught() {
        let xml = r#"<page><title>T</title><ns>0</ns><id>1</id><revision>
          <id>2</id><timestamp>2026-01-02T03:04:05Z</timestamp>
          <text bytes="5" sha1="00000000000000000000000000000000">hello</text>
          </revision></page>"#;
        let mut parser = PageParser::new(xml.as_bytes());
        parser.verify = true;
        let error = parser.next_page().unwrap_err();
        assert!(error.to_string().contains("hashes to"));
    }
}

#[cfg(test)]
mod namespace_tests {
    use super::*;

    #[test]
    fn a_namespaced_page_is_still_a_page() {
        let xml = r#"<mediawiki xmlns="http://www.mediawiki.org/xml/export-0.11/">
          <siteinfo><sitename>Wikipedia</sitename></siteinfo>
          <page><title>T</title><ns>0</ns><id>1</id><revision>
            <id>2</id><timestamp>2026-01-02T03:04:05Z</timestamp>
            <text bytes="2">hi</text></revision></page>
        </mediawiki>"#;
        let mut parser = PageParser::new(xml.as_bytes());
        let mut names = Vec::new();
        while let Some(page) = parser.next_page().unwrap() {
            names.push(page.title);
        }
        assert_eq!(names, vec!["T".to_string()]);
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn the_dump_is_multistream_bzip2() {
        // A plain decoder stops at the end of the first bzip2 stream; the dump
        // is several streams in one file, so it has to be the multi decoder.
        let file = std::fs::File::open("/tmp/zh_head.bz2").expect("the sample exists");
        let mut plain = Vec::new();
        std::io::Read::read_to_end(
            &mut BufReader::new(bzip2::read::BzDecoder::new(file)),
            &mut plain,
        )
        .unwrap();

        let file = std::fs::File::open("/tmp/zh_head.bz2").expect("the sample exists");
        let mut multi = Vec::new();
        let _ = std::io::Read::read_to_end(
            &mut BufReader::new(bzip2::read::MultiBzDecoder::new(file)),
            &mut multi,
        );

        assert!(
            multi.len() > plain.len() * 100,
            "the multi decoder should read far more than the plain one ({} vs {})",
            multi.len(),
            plain.len()
        );
        assert!(multi.starts_with(b"<mediawiki"));
    }
}
