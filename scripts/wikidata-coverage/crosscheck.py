#!/usr/bin/env python3
"""Independent cross-check of the SPARQL-derived numbers using the Wikidata
Action API (wbgetentities) on the matched items.

This validates:
  - does the item really have a P279 claim?  (claims.P279)
  - does the item really have zh altLabels?   (aliases with lang zh / zh-hans / zh-hant)
  - does the item really have altLabels in any language?
and additionally reports the *zhwiki sitelink title* stored by Wikidata, so we
can confirm the join was on the right title.
"""
import json, sys, time, urllib.parse, urllib.request, urllib.error

UA = "wkpd-research/0.1 (https://github.com/wkpd-dev/wkpd; contact: https://github.com/wkpd-dev/wkpd/issues)"
API = "https://www.wikidata.org/w/api.php"
stats = {"requests": 0, "errors": 0, "retries": 0}

def api(params, tries=6):
    url = API + "?" + urllib.parse.urlencode(params)
    for i in range(tries):
        stats["requests"] += 1
        req = urllib.request.Request(url)
        req.add_header("User-Agent", UA)
        req.add_header("Api-User-Agent", UA)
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

def main():
    d = json.load(open("/tmp/wkpd-research/matches.json", encoding="utf-8"))
    matches = d["matches"]
    qids = [m["item"].rsplit("/", 1)[-1] for m in matches]
    # map qid -> row
    byq = {m["item"].rsplit("/", 1)[-1]: m for m in matches}
    out = {}
    B = 45
    for i in range(0, len(qids), B):
        bq = qids[i:i+B]
        r = api({"action": "wbgetentities", "ids": "|".join(bq),
                 "props": "sitelinks|aliases|claims", "sitefilter": "zhwiki",
                 "format": "json"})
        ents = r.get("entities", {})
        for qid, e in ents.items():
            sl = (e.get("sitelinks", {}) or {}).get("zhwiki", {}) or {}
            al = e.get("aliases", {}) or {}
            n_alias = 0
            alias_langs = set()
            for lang, lst in al.items():
                n_alias += len(lst)
                alias_langs.add(lang)
            p279 = (e.get("claims", {}) or {}).get("P279", []) or []
            out[qid] = {
                "sitelink_title": sl.get("title"),
                "badtitle": sl.get("badtitle"),
                "n_aliases": n_alias,
                "alias_langs": sorted(alias_langs),
                "n_p279": len(p279),
                "p279_ids": [c.get("mainsnak", {}).get("datavalue", {}).get("value", {}).get("id")
                             for c in p279],
            }
        sys.stderr.write(f"crosscheck {i//B}/{(len(qids)+B-1)//B} got {len(out)} "
                         f"req={stats['requests']}\n")
    json.dump(out, open("/tmp/wkpd-research/crosscheck.json", "w", encoding="utf-8"),
              ensure_ascii=False, indent=1)
    print(json.dumps({"n": len(out), "stats": stats}))

if __name__ == "__main__":
    main()
