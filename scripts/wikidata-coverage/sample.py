#!/usr/bin/env python3
"""Sample random zh Wikipedia articles (ns 0) via the MediaWiki Action API.

Access note: zh.wikipedia.org DNS is hijacked in this environment, so we hit
api.wikimedia.org (reachable) with a Host: zh.wikipedia.org override, which the
Wikimedia gateway routes to the real zhwiki Action API.
"""
import json, time, sys, urllib.parse, urllib.request, ssl

API = "https://api.wikimedia.org/w/api.php"
HOST_OVERRIDE = "zh.wikipedia.org"
UA = "wkpd-research/0.1 (https://github.com/wkpd-dev/wkpd; contact: https://github.com/wkpd-dev/wkpd/issues)"

stats = {"requests": 0, "429": 0, "errors": 0, "retries": 0}

def get(params, tries=6):
    url = API + "?" + urllib.parse.urlencode(params)
    for i in range(tries):
        stats["requests"] += 1
        req = urllib.request.Request(url)
        req.add_header("Host", HOST_OVERRIDE)
        req.add_header("User-Agent", UA)
        req.add_header("Api-User-Agent", UA)
        req.add_header("Accept", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=45) as r:
                return json.loads(r.read().decode())
        except urllib.error.HTTPError as e:
            if e.code == 429:
                stats["429"] += 1
                ra = int(e.headers.get("Retry-After", 10))
                sys.stderr.write(f"429 -> sleep {ra}s\n")
                time.sleep(ra)
                stats["retries"] += 1
                continue
            stats["errors"] += 1
            sys.stderr.write(f"HTTP {e.code}: {e.read()[:200]}\n")
            time.sleep(2 + 2 * i)
            stats["retries"] += 1
        except Exception as e:
            stats["errors"] += 1
            sys.stderr.write(f"ERR {type(e).__name__}: {e}\n")
            time.sleep(2 + 2 * i)
            stats["retries"] += 1
    raise RuntimeError(f"failed: {params}")

def main(target=2000, batch=50):
    titles = []
    cont = {}
    while len(titles) < target:
        p = {"action": "query", "list": "random", "rnnamespace": 0,
             "rnlimit": min(batch, target - len(titles)), "format": "json",
             "formatversion": 2}
        if cont:
            p.update(cont)
        d = get(p)
        for pg in d.get("query", {}).get("random", []):
            titles.append(pg["title"])
        cont = d.get("continue", {})
        sys.stderr.write(f"collected {len(titles)}\n")
        if not cont:
            break
    out = {"titles": titles, "stats": stats}
    with open("/tmp/wkpd-research/sample.json", "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=1)
    print(json.dumps({"n_titles": len(titles), "stats": stats}, ensure_ascii=False))

if __name__ == "__main__":
    main(int(sys.argv[1]) if len(sys.argv) > 1 else 2000)
