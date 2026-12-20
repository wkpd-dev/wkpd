#!/usr/bin/env python3
"""For unmatched titles, probe alternative title forms against Wikidata's
zhwiki sitelink title, using the Wikidata Action API (wbsearchentities /
wbgetentities) which is far cheaper than SPARQL here.

For each unmatched title we try:
  T  = title as sampled
  B  = base title with the trailing parenthetical removed
and ask Wikidata for the item whose zhwiki sitelink is exactly that title,
by searching entities with the zhwiki site filter.
"""
import json, re, sys, time, urllib.parse, urllib.request, urllib.error

UA = "wkpd-research/0.1 (https://github.com/wkpd-dev/wkpd; contact: https://github.com/wkpd-dev/wkpd/issues)"
API = "https://www.wikidata.org/w/api.php"
stats = {"requests": 0, "errors": 0, "retries": 0}

def api(params, tries=6):
    url = API + "?" + urllib.parse.urlencode(params)
    for i in range(tries):
        stats["requests"] += 1
        req = urllib.request.Request(url)
        req.add_header("User-Agent", UA); req.add_header("Api-User-Agent", UA)
        try:
            with urllib.request.urlopen(req, timeout=45) as r:
                return json.loads(r.read().decode())
        except urllib.error.HTTPError as e:
            stats["errors"] += 1; sys.stderr.write(f"HTTP {e.code}\n")
            time.sleep(2 + 2*i); stats["retries"] += 1
        except Exception as e:
            stats["errors"] += 1; sys.stderr.write(f"ERR {type(e).__name__}\n")
            time.sleep(2 + 2*i); stats["retries"] += 1
    return {}

def base_title(t):
    return re.sub(r"\s*[（(][^（）()]{1,25}[）)]\s*$", "", t).strip()

def find_by_zhwiki_title(title):
    """Find the Wikidata item whose zhwiki sitelink title == title."""
    r = api({"action": "wbsearchentities", "search": title, "language": "zh",
             "uselang": "zh", "type": "item", "sitefilter": "zhwiki",
             "limit": 10, "format": "json"})
    if not r: return []
    out = []
    for it in r.get("search", []) or []:
        sl = it.get("sitelink")
        if sl == title:
            out.append(it.get("id"))
    # also fetch entities to read the real zhwiki sitelink title
    res = []
    if out:
        e = api({"action": "wbgetentities", "ids": "|".join(out[:5]),
                 "props": "sitelinks|claims", "sitefilter": "zhwiki", "format": "json"})
        for qid, ent in (e.get("entities", {}) or {}).items():
            sl = (ent.get("sitelinks", {}) or {}).get("zhwiki", {}) or {}
            res.append({"qid": qid, "zhwiki_title": sl.get("title"),
                        "n_p279": len((ent.get("claims", {}) or {}).get("P279", []) or [])})
    return res

def main():
    titles = json.load(open("/tmp/wkpd-research/unmatched_titles.json", encoding="utf-8"))
    out = []
    for i, t in enumerate(titles):
        rec = {"title": t, "base": base_title(t)}
        rec["exact"] = find_by_zhwiki_title(t)
        rec["base_found"] = find_by_zhwiki_title(rec["base"]) if rec["base"] != t else []
        out.append(rec)
        if i % 20 == 0:
            sys.stderr.write(f"probe {i}/{len(titles)}\n")
            json.dump(out, open("/tmp/wkpd-research/probe_partial.json", "w", encoding="utf-8"),
                      ensure_ascii=False, indent=1)
    json.dump(out, open("/tmp/wkpd-research/probe.json", "w", encoding="utf-8"),
              ensure_ascii=False, indent=1)
    print(json.dumps({"n": len(out), "stats": stats}))

if __name__ == "__main__":
    main()
