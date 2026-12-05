---
language:
  - multilingual
license: cc-by-sa-4.0
task_categories:
  - text
pretty_name: Wikipedia
format:
  - parquet
{configs}---

# Wikipedia

The current articles of Wikipedia, as Parquet. Every page of a language's
article dump, with its text, its namespace, and whether it is a redirect.

Each language is a configuration of this dataset, in a directory of its own,
so that the Hub's loader finds them without being told:

```python
from datasets import load_dataset

english = load_dataset("wkpd-dev/wkpd", "en")
```

| language | pages | shards | size | dump |
|---|---|---|---|---|
{rows}

## The shape of a page

| column | type | what it is |
|---|---|---|
| `page_id` | int32 | the page's number, which never changes |
| `title` | string | the title, as it was when the dump was taken |
| `ns` | int32 | the namespace; 0 is an article |
| `text` | string | the wikitext |
| `is_redirect` | boolean | whether the page is a redirect |
| `redirect_title` | string | where the redirect points |
| `rev_timestamp` | string | when the page was last changed |
| `revision_id` | int64 | which revision this is |

The dump holds more than articles: it holds the categories and the templates
as well, which is why `ns` is there.

## Finding a page

`<language>/index/index.parquet` maps a title to its page and to the shard the
page is in, sorted by title so that a lookup is a range scan rather than a
table scan.

```sql
SELECT text FROM read_parquet('en/data/*.parquet') WHERE page_id = 42;
```

## Where it came from

The dumps are the monthly ones from <https://dumps.wikimedia.org/>. The date
of each is in the table above and in that language's own manifest.

## The rules

The text of Wikipedia is under CC BY-SA 4.0. Attribution goes to the Wikipedia
contributors, whose work this is.
