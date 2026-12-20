#!/usr/bin/env python3
"""Measure Wikidata coverage for a sample of zh Wikipedia articles.

For each batch of sampled titles:
  - does a Wikidata item exist whose zhwiki sitelink is exactly this title?
  - does that item have a P279 (subclass of) statement?
  - does it have a skos:altLabel in Chinese / in any language?
"""
import json, sys, time
from sparql_post import query, stats

VALS = "VALUES ?title { %s }"

def batch_query(titles):
    vals = " ".join(
        '"' + t.replace("\\", "\\\\").replace('"', '\\"').replace("\n", " ") + '"'
        for t in titles)
    q = f"""
SELECT ?title ?item
       (EXISTS {{ ?item wdt:P279 ?parent . }} AS ?hasP279)
       (EXISTS {{ ?item skos:altLabel ?al . FILTER(LANG(?al) = "zh") }} AS ?hasAltZh)
       (EXISTS {{ ?item skos:altLabel ?al2 . }} AS ?hasAltAny)
       (COUNT(DISTINCT ?parent) AS ?p279count)
       (COUNT(DISTINCT ?al) AS ?altZhCount)
       (COUNT(DISTINCT ?al2) AS ?altAnyCount)
WHERE {{
  {VALS % vals}
  ?article schema:about ?item ;
           schema:isPartOf <https://zh.wikipedia.org/> .
  ?article schema:name ?title .
  OPTIONAL {{ ?item wdt:P279 ?parent . }}
  OPTIONAL {{ ?item skos:altLabel ?al . FILTER(LANG(?al) = "zh") }}
  OPTIONAL {{ ?item skos:altLabel ?al2 . }}
}}
GROUP BY ?title ?item
"""
    return q

def main():
    sample = json.load(open("/tmp/wkpd-research/sample.json", encoding="utf-8"))
    titles = sample["titles"]
    print(f"sample size = {len(titles)}", file=sys.stderr)
    B = 40
    results = []
    t0 = time.time()
    for i in range(0, len(titles), B):
        bt = titles[i:i + B]
        q = batch_query(bt)
        try:
            d = query(q)
        except Exception as e:
            print(f"BATCH_FAIL {i} {e}", file=sys.stderr)
            continue
        for row in d["results"]["bindings"]:
            results.append({
                "title": row["title"]["value"],
                "item": row["item"]["value"],
                "hasP279": row["hasP279"]["value"] == "true",
                "hasAltZh": row["hasAltZh"]["value"] == "true",
                "hasAltAny": row["hasAltAny"]["value"] == "true",
                "p279count": int(row["p279count"]["value"]),
                "altZhCount": int(row["altZhCount"]["value"]),
                "altAnyCount": int(row["altAnyCount"]["value"]),
            })
        print(f"batch {i//B}: cumulative matched {len(results)} "
              f"({time.time()-t0:.0f}s, req={stats['requests']})", file=sys.stderr)
    json.dump({"sample_titles": titles, "matches": results, "stats": stats},
              open("/tmp/wkpd-research/matches.json", "w", encoding="utf-8"),
              ensure_ascii=False, indent=1)
    print(json.dumps({"n_sample": len(titles), "n_matched": len(results),
                      "stats": stats, "wall": round(time.time()-t0, 1)}))

if __name__ == "__main__":
    main()
