# wkpd

> **Wikipedia dumps, as Parquet.**

Wikipedia's article dumps are XML: the English one is 27 GB compressed and about
120 GB of text, and asking it a question means reading all of it. `wkpd` turns
each dump into Parquet — sharded, indexed, and compressed — and publishes it, so
that a program can fetch one page, or one million, and pay for only what it
reads.

- **Verified, not just converted.** Every page is checked against the length
  and the SHA-1 that the dump itself carries. A page that does not check out
  stops the run.
- **Indexed.** `index/index.parquet` maps a title to its page and to the shard
  the page is in, sorted by title so that a lookup is a range scan rather than
  a table scan.
- **Published without a stored key.** The monthly workflow proves its identity
  to the Hub with a GitHub OIDC token and gets back a short-lived token, so
  there is no `HF_TOKEN` in the repository to leak or to rotate.

## The repository

| Path | What it is |
| --- | --- |
| `src/xml.rs` | Reading pages out of a MediaWiki XML dump, and checking them against the dump's own hashes |
| `src/dump.rs` | Finding a finished dump, and fetching it |
| `src/parse.rs` | Stage one: the dump becomes an Arrow cache |
| `src/build.rs` | Stage two: the cache becomes Parquet shards, an index, and a manifest |
| `src/schema.rs` | The shape of a page, and of the index |
| `.github/workflows/wikipedia-parquet.yml` | The monthly run |
| `.github/workflows/hf-oidc.yml` | A ninety-second proof that the Hub will accept the run |

## Using it

```sh
cargo build --release

# The newest finished dump of a language.
./target/release/wkpd find --lang zh > dump.json

# Fetch it.
./target/release/wkpd fetch --dump dump.json --out dumps

# Turn it into Parquet, checking every page on the way.
./target/release/wkpd convert dumps/*.bz2 --out out --verify

# Write the dataset card.
./target/release/wkpd card --out out --lang zh
```

`out/` then holds:

```
data/page_id_range=0000000001-0000200000.parquet
index/index.parquet
manifest.json
README.md
```

And the queries a program wants are ordinary:

```sql
-- one page, by its number
SELECT text FROM read_parquet('data/*.parquet') WHERE page_id = 42;

-- one page, by its title
SELECT page_id, range_file FROM read_parquet('index/index.parquet') WHERE title = 'Anarchism';
```

## Why the conversion is in two stages

Parsing a dump is expensive — the English one is hours of XML — and how a page
is encoded is a question worth asking many times: which codec, which level,
which row group size, which column encoding. So the two are separate.

`wkpd parse` reads the dump into an Arrow cache, once. `wkpd build` turns the
cache into Parquet, as often as the experiments need. `wkpd bench` runs the
second over a range of encodings and reports what each one costs in bytes and
in what a lookup has to read.

The monthly workflow does not need the cache at all: it knows the encoding it
wants, so it uses `wkpd convert`, which goes from the dump to the shards in
one pass and never holds the text anywhere but in the shard being written.

## Publishing: the one-time setup

The workflow pushes with the Hub's *Trusted Publishers*, so no key is stored
anywhere. It does need one thing set up on the Hub, once:

1. Create the dataset repository `wkpd-dev/wkpd` under the `wkpd-dev`
   organisation, and make it public.
2. Open `https://huggingface.co/wkpd-dev/wkpd/settings` and add a
   **Trusted Publisher**:
   - **Provider**: GitHub Actions
   - **Claims**:
     - `repository` = `wkpd-dev/wkpd`
     - `branch` = `main`
     - `workflow` = `wikipedia-parquet.yml`

Then run `.github/workflows/hf-oidc.yml` by hand. It prints what GitHub says
about the job and what the Hub says back, and never prints a token.

The Hub organisation the dataset lives under is a repository variable,
`HF_OWNER`, so it can be changed without touching the workflow.

## One dataset, several languages

Every language is a directory of the one repository — `en/`, `zh/` — which is
the shape the Hub's loader expects of a dataset with several configurations:

```python
from datasets import load_dataset

english = load_dataset("wkpd-dev/wkpd", "en")
```

Each language brings its own shards, its own index, its own manifest and its
own card, so one language can be replaced without touching the others.

## The licence

The code is under Apache-2.0. The **data** is not: Wikipedia's text is under
CC BY-SA 4.0, and the attribution is the contributors, whose work it is. Each
published dataset says so in its own card.
