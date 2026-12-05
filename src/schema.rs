//! The shape of a page, and of the tables built from pages.

use std::sync::Arc;

use arrow_array::builder::{BooleanBuilder, Int32Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema, SchemaRef};

/// One page, as a Wikipedia dump has it.
#[derive(Debug, Default, Clone)]
pub struct Page {
    pub page_id: i32,
    pub title: String,
    pub ns: i32,
    pub text: String,
    pub is_redirect: bool,
    pub redirect_title: String,
    pub rev_timestamp: String,
    pub revision_id: i64,
}

/// The columns of a data shard, in order.
///
/// `ns` is kept because a `pages-articles` dump is not only articles: measured on
/// zhwiki 20261201, 54% of the pages are in namespace 0, 26% are categories and
/// 12% are templates. Dropping the namespace would make the rest unreachable.
pub fn page_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("page_id", DataType::Int32, false),
        Field::new("title", DataType::Utf8, false),
        Field::new("ns", DataType::Int32, false),
        Field::new("text", DataType::Utf8, false),
        Field::new("is_redirect", DataType::Boolean, false),
        Field::new("redirect_title", DataType::Utf8, false),
        Field::new("rev_timestamp", DataType::Utf8, false),
        Field::new("revision_id", DataType::Int64, false),
    ]))
}

/// The edges: which page links to which title.
///
/// The target is a title and not a page id, because the page it points at may
/// not exist — and because the index is what turns a title into a page id.
/// Resolving them is a join, and a join over a sorted index is cheap.
pub fn links_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("from_page_id", DataType::Int32, false),
        Field::new("target_title", DataType::Utf8, false),
    ]))
}

/// The index: how a title finds its page, and the shard the page lives in.
///
/// Sorted by title, because that is what makes a lookup a range scan instead of
/// a table scan: the row group statistics then rule out everything but the
/// groups whose titles bracket the one asked for.
pub fn index_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("title", DataType::Utf8, false),
        Field::new("page_id", DataType::Int32, false),
        Field::new("ns", DataType::Int32, false),
        Field::new("is_redirect", DataType::Boolean, false),
        Field::new("redirect_title", DataType::Utf8, false),
        Field::new("range_file", DataType::Utf8, false),
    ]))
}

/// Accumulates pages into record batches.
pub struct PageBuilder {
    schema: SchemaRef,
    page_id: Int32Builder,
    title: StringBuilder,
    ns: Int32Builder,
    text: StringBuilder,
    is_redirect: BooleanBuilder,
    redirect_title: StringBuilder,
    rev_timestamp: StringBuilder,
    revision_id: Int64Builder,
    len: usize,
}

impl Default for PageBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PageBuilder {
    pub fn new() -> Self {
        Self {
            schema: page_schema(),
            page_id: Int32Builder::new(),
            title: StringBuilder::new(),
            ns: Int32Builder::new(),
            text: StringBuilder::new(),
            is_redirect: BooleanBuilder::new(),
            redirect_title: StringBuilder::new(),
            rev_timestamp: StringBuilder::new(),
            revision_id: Int64Builder::new(),
            len: 0,
        }
    }

    pub fn push(&mut self, page: &Page) {
        self.page_id.append_value(page.page_id);
        self.title.append_value(&page.title);
        self.ns.append_value(page.ns);
        self.text.append_value(&page.text);
        self.is_redirect.append_value(page.is_redirect);
        self.redirect_title.append_value(&page.redirect_title);
        self.rev_timestamp.append_value(&page.rev_timestamp);
        self.revision_id.append_value(page.revision_id);
        self.len += 1;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Take the accumulated pages as a batch, leaving the builder empty.
    pub fn finish(&mut self) -> RecordBatch {
        self.len = 0;
        RecordBatch::try_new(
            self.schema.clone(),
            vec![
                Arc::new(self.page_id.finish()) as ArrayRef,
                Arc::new(self.title.finish()) as ArrayRef,
                Arc::new(self.ns.finish()) as ArrayRef,
                Arc::new(self.text.finish()) as ArrayRef,
                Arc::new(self.is_redirect.finish()) as ArrayRef,
                Arc::new(self.redirect_title.finish()) as ArrayRef,
                Arc::new(self.rev_timestamp.finish()) as ArrayRef,
                Arc::new(self.revision_id.finish()) as ArrayRef,
            ],
        )
        .expect("the page schema matches what the builders make")
    }
}

/// The index, accumulated.
pub struct IndexBuilder {
    schema: SchemaRef,
    title: StringBuilder,
    page_id: Int32Builder,
    ns: Int32Builder,
    is_redirect: BooleanBuilder,
    range_file: StringBuilder,
    len: usize,
}

impl Default for IndexBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexBuilder {
    pub fn new() -> Self {
        Self {
            schema: index_schema(),
            title: StringBuilder::new(),
            page_id: Int32Builder::new(),
            ns: Int32Builder::new(),
            is_redirect: BooleanBuilder::new(),
            range_file: StringBuilder::new(),
            len: 0,
        }
    }

    pub fn push(&mut self, title: &str, page_id: i32, ns: i32, is_redirect: bool, range_file: &str) {
        self.title.append_value(title);
        self.page_id.append_value(page_id);
        self.ns.append_value(ns);
        self.is_redirect.append_value(is_redirect);
        self.range_file.append_value(range_file);
        self.len += 1;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn finish(&mut self) -> RecordBatch {
        self.len = 0;
        RecordBatch::try_new(
            self.schema.clone(),
            vec![
                Arc::new(self.title.finish()) as ArrayRef,
                Arc::new(self.page_id.finish()) as ArrayRef,
                Arc::new(self.ns.finish()) as ArrayRef,
                Arc::new(self.is_redirect.finish()) as ArrayRef,
                Arc::new(self.range_file.finish()) as ArrayRef,
            ],
        )
        .expect("the index schema matches what the builders make")
    }
}

/// Accumulates edges.
pub struct LinksBuilder {
    schema: SchemaRef,
    from_page_id: Int32Builder,
    target_title: StringBuilder,
    len: usize,
}

impl Default for LinksBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl LinksBuilder {
    pub fn new() -> Self {
        Self {
            schema: links_schema(),
            from_page_id: Int32Builder::new(),
            target_title: StringBuilder::new(),
            len: 0,
        }
    }

    pub fn push(&mut self, from_page_id: i32, target_title: &str) {
        self.from_page_id.append_value(from_page_id);
        self.target_title.append_value(target_title);
        self.len += 1;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn finish(&mut self) -> RecordBatch {
        self.len = 0;
        RecordBatch::try_new(
            self.schema.clone(),
            vec![
                Arc::new(self.from_page_id.finish()) as ArrayRef,
                Arc::new(self.target_title.finish()) as ArrayRef,
            ],
        )
        .expect("the links schema matches what the builders make")
    }
}
