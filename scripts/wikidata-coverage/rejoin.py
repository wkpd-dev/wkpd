#!/usr/bin/env python3
"""Re-run the join for the 330 unmatched titles using the *base* title
(parenthetical qualifier stripped) to test whether Wikidata links them
under the base title instead.
"""
import json, re, sys, time, urllib.parse
from sparql_post import query, stats

def wurl(t):
    return "https://zh.wikipedia.org/wiki/" + urllib.parse.quote(t.replace(" ", "_"))

def base_title(t):
    return re.sub(r"\s*[（(][^（）()]{1,25}[）)]\s*$", "", t).strip()

def batch_query(urls):
    vals = " ".join("<%s>" % u for u in urls)
    return f"""
SELECT ?article ?item ?title
       (GROUP_CONCAT(DISTINCT ?parent; separator=" ") AS ?p279q)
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

def clean(lst):
    return [x for x in lst if x.strip()]

def main():
    titles = json.load(open("/tmp/wkpd-research/unmatched_titles.json", encoding="utf-8"))
    cands = []
    for t in titles:
        b = base_title(t)
        cands.append((t, b, wurl(b)))
    # dedupe candidate urls
    by_url = {}
    for t, b, u in cands:
        by_url.setdefault(u, []).append((t, b))
    urls = list(by_url.keys())
    print(f"{len(titles)} unmatched titles -> {len(urls)} distinct base-title URLs", file=sys.stderr)
    res = {}
    B = 40
    t0 = time.time()
    for i in range(0, len(urls), B):
        bu = urls[i:i+B]
        try:
            d = query(batch_query(bu))
        except Exception as e:
            print(f"FAIL {i}: {e}", file=sys.stderr)
            continue
        for row in d["results"]["bindings"]:
            res[row["article"]["value"]] = {
                "item": row["item"]["value"],
                "wd_title": row["title"]["value"],
                "p279q": clean((row.get("p279q", {}).get("value", "") or "").split()),
                "altsZh": clean((row.get("altsZh", {}).get("value", "") or "").split("\x1f")),
                "altsAny": clean((row.get("altsAny", {}).get("value", "") or "").split("\x1f")),
            }
        print(f"batch {i//B}: matched {len(res)} ({time.time()-t0:.0f}s req={stats['requests']})",
              file=sys.stderr)
    # per original title
    out = []
    for t, b, u in cands:
        r = res.get(u)
        out.append({"title": t, "base": b, "found_under_base": bool(r),
                    "wd_title": r["wd_title"] if r else None,
                    "item": r["item"] if r else None,
                    "base_equals_wd_title": (r["wd_title"] == b) if r else None,
                    "p279q": r["p279q"] if r else None,
                    "altsZh": r["altsZh"] if r else None,
                    "altsAny": r["altsAny"] if r else None})
    json.dump(out, open("/tmp/wkpd-research/rejoin.json", "w", encoding="utf-8"),
              ensure_ascii=False, indent=1)
    nfound = sum(1 for o in out if o["found_under_base"])
    print(json.dumps({"n_unmatched": len(titles), "found_under_base": nfound,
                      "stats": stats, "wall": round(time.time()-t0,1)}))

if __name__ == "__main__":
    main()
