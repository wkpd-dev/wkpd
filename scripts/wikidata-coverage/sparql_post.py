#!/usr/bin/env python3
"""SPARQL POST to WDQS with proper UA, retry on 429/5xx, request counting."""
import json, time, sys, urllib.request, urllib.error, urllib.parse
UA = "wkpd-research/0.1 (https://github.com/wkpd-dev/wkpd; contact: https://github.com/wkpd-dev/wkpd/issues)"
ENDPOINT = "https://query.wikidata.org/sparql"
stats = {"requests": 0, "429": 0, "errors": 0, "retries": 0, "seconds": 0.0}

def query(q, tries=6, timeout=70):
    data = urllib.parse.urlencode({"query": q, "format": "json"}).encode()
    for i in range(tries):
        stats["requests"] += 1
        t0 = time.time()
        req = urllib.request.Request(ENDPOINT, data=data,
            headers={"Accept": "application/sparql-results+json",
                     "User-Agent": UA, "Api-User-Agent": UA,
                     "Content-Type": "application/x-www-form-urlencoded"})
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                stats["seconds"] += time.time() - t0
                return json.loads(r.read().decode())
        except urllib.error.HTTPError as e:
            if e.code == 429:
                stats["429"] += 1
                ra = int(e.headers.get("Retry-After", 10))
                sys.stderr.write(f"429 -> sleep {ra}s\n")
                time.sleep(ra); stats["retries"] += 1; continue
            stats["errors"] += 1
            sys.stderr.write(f"HTTP {e.code}: {e.read()[:300]}\n")
            time.sleep(3 + 3 * i); stats["retries"] += 1
        except Exception as e:
            stats["errors"] += 1
            sys.stderr.write(f"ERR {type(e).__name__}: {e}\n")
            time.sleep(3 + 3 * i); stats["retries"] += 1
    raise RuntimeError("query failed after retries")
