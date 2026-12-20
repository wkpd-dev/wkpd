#!/usr/bin/env python3
"""Measure Wikidata coverage for a sample of zh Wikipedia articles.

Join key: the zhwiki sitelink URL, i.e.
  <https://zh.wikipedia.org/wiki/<percent-encoded title>
matched via `?article schema:about ?item ; schema:isPartOf <https://zh.wikipedia.org/>`.
The article's `schema:name` is returned so we can verify the title is exactly
the sampled title (not a same-prefix different article).

Per matched item we also collect:
  - hasP279   : at least one wdt:P279 statement
  - hasAltZh  : at least one skos:altLabel with LANG() = "zh"
  - hasAltAny : at least one skos:altLabel in any language
  - counts for each
  - p279Values: the raw P279 Q-ids (for the depth/hierarchy analysis)
"""
import json, sys, time, urllib.parse
from sparql_post import query, stats

API = "https://api.wikimedia.org/w/api.php"
UA = "wkpd-research/0.1 (https://github.com/wkpd-dev/wkpd; contact: https://github.com/wkpd-dev/wkpd/issues)"

def wkey(title):
    """zh.wikipedia URL form of a title (underscores, percent-encoded)."""
    return "https://zh.wikipedia.org/wiki/" + urllib.parse.quote(title.replace(" ", "_"))

def batch_query(titles):
    vals = " ".join("<%s>" % wkey(t) for t in titles)
    return f"""
SELECT ?article ?item ?title (GROUP_CONCAT(DISTINCT ?parent; separator=" ") AS ?p279q)
       (GROUP_CONCAT(DISTINCT ?al; separator="\\u001f") AS ?altsZh)
       (GROUP_CONCAT(DISTINCT ?al2; separator="\\u001f") AS ?altsAny)
WHERE {{
  VALUES ?article {{ {vals} }}
  ?article schema:about ?item ;
           schema:isPartOf <https://zh.wikipedia.org/> ;
           schema:name ?title .
  OPTIONAL {{ ?item wdt:P279 ?parent . }}
  OPTIONAL {{ ?item skos:altLabel ?al . FILTER(LANG(?al) = "zh") }}
  OPTIONAL {{ ?item skos:altLabel ?al2 . }}
}}
GROUP BY ?article ?item ?title
"""

def main():
    sample = json.load(open("/tmp/wkpd-research/sample.json", encoding="utf-8"))
    titles = sample["titles"]
    print(f"sample size = {len(titles)}", file=sys.stderr)
    B = 40
    results = []
    t0 = time.time()
    for i in range(0, len(titles), B):
        bt = titles[i:i + B]
        try:
            d = query(batch_query(bt))
        except Exception as e:
            print(f"BATCH_FAIL {i}: {e}", file=sys.stderr)
            continue
        for row in d["results"]["bindings"]:
            results.append({
                "article": row["article"]["value"],
                "item": row["item"]["value"],
                "wd_title": row["title"]["value"],
                "p279q": (row.get("p279q", {}).get("value", "") or "").split(),
                "altsZh": (row.get("altsZh", {}).get("value", "") or "").split(""),
                "altsAny": (row.get("altsAny", {}).get("value", "") or "").split(""),
            })
        print(f"batch {i//B}: cum={len(results)} ({time.time()-t0:.0f}s req={stats['requests']} "
              f"429={stats['429']})", file=sys.stderr)
    json.dump({"sample_titles": titles, "matches": results, "stats": stats},
              open("/tmp/wkpd-research/matches.json", "w", encoding="utf-8"),
              ensure_ascii=False, indent=1)
    print(json.dumps({"n_sample": len(titles), "n_matched": len(results),
                      "stats": stats, "wall": round(time.time() - t0, 1)}))

if __name__ == "__main__":
    main()
