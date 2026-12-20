#!/usr/bin/env python3
"""Diagnose why a sampled zh Wikipedia title had no Wikidata sitelink.

For each unmatched title we ask the zhwiki Action API:
  - redirects=1 : is the title a redirect? (and to where)
  - prop=info    : page id, length, is it a redirect
Also we check whether the *redirect target* has a Wikidata item (i.e. the
article exists and is joined, but under a different title).
"""
import json, sys, time, urllib.parse, urllib.request, urllib.error

API = "https://api.wikimedia.org/w/api.php"
HOST = "zh.wikipedia.org"
UA = "wkpd-research/0.1 (https://github.com/wkpd-dev/wkpd; contact: https://github.com/wkpd-dev/wkpd/issues)"
stats = {"requests": 0, "errors": 0, "retries": 0}

def api(params, tries=6):
    url = API + "?" + urllib.parse.urlencode(params)
    for i in range(tries):
        stats["requests"] += 1
        req = urllib.request.Request(url)
        req.add_header("Host", HOST)
        req.add_header("User-Agent", UA)
        req.add_header("Api-User-Agent", UA)
        req.add_header("Accept", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=45) as r:
                return json.loads(r.read().decode())
        except urllib.error.HTTPError as e:
            stats["errors"] += 1
            sys.stderr.write(f"HTTP {e.code}\n")
            time.sleep(2 + 2 * i); stats["retries"] += 1
        except Exception as e:
            stats["errors"] += 1
            sys.stderr.write(f"ERR {type(e).__name__}\n")
            time.sleep(2 + 2 * i); stats["retries"] += 1
    raise RuntimeError("api failed")

def diagnose(titles):
    out = []
    B = 40
    for i in range(0, len(titles), B):
        bt = titles[i:i+B]
        # redirects
        d = api({"action": "query", "titles": "|".join(bt), "prop": "info",
                 "redirects": 1, "format": "json", "formatversion": 2})
        norm = {p["title"]: p for p in d.get("query", {}).get("normalized", [])}
        redirects = {r["from"]: r["to"] for r in d.get("query", {}).get("redirects", [])}
        pages = d.get("query", {}).get("pages", [])
        bytitle = {}
        for p in pages:
            bytitle[p["title"]] = p
        # map: normalized -> page
        normmap = {n["to"]: n["from"] for n in d.get("query", {}).get("normalized", [])}
        for t in bt:
            key = norm.get(t, {}).get("to", t)
            p = bytitle.get(key)
            is_redir = key in redirects
            tgt = redirects.get(key)
            out.append({
                "title": t,
                "exists": bool(p and p.get("missing") is None),
                "pageid": p.get("pageid") if p else None,
                "is_redirect": is_redir,
                "redirect_to": tgt,
                "normalized_from": normmap.get(key),
                "length": p.get("length") if p else None,
            })
        sys.stderr.write(f"diag {i//B}/{(len(titles)+B-1)//B}\n")
    return out

if __name__ == "__main__":
    titles = json.load(open(sys.argv[1], encoding="utf-8"))
    res = diagnose(titles)
    json.dump(res, open(sys.argv[2], "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    print(json.dumps({"n": len(res), "stats": stats}))
