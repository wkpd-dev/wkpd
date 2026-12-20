#!/usr/bin/env python3
"""Compute the headline numbers from matches.json."""
import json, sys, urllib.parse

d = json.load(open("/tmp/wkpd-research/matches.json", encoding="utf-8"))
titles = d["sample_titles"]
matches = d["matches"]

def clean(lst):
    """GROUP_CONCAT over an empty OPTIONAL yields a single space -> [""].
    Treat that as empty."""
    return [x for x in lst if x.strip()]

for m in matches:
    m["p279q"] = clean(m["p279q"])
    m["altsZh"] = clean(m["altsZh"])
    m["altsAny"] = clean(m["altsAny"])

def wkey(t):
    return "https://zh.wikipedia.org/wiki/" + urllib.parse.quote(t.replace(" ", "_"))

# exactness check: does the matched article's schema:name equal the sampled title?
by_art = {m["article"]: m for m in matches}
exact, url_only = [], []
for t in titles:
    k = wkey(t)
    if k in by_art:
        m = by_art[k]
        (exact if m["wd_title"] == t else url_only).append((t, m))
    else:
        pass
matched_titles = {t for t, _ in exact} | {t for t, _ in url_only}
unmatched = [t for t in titles if t not in matched_titles]

n = len(titles)
print(f"sample N                = {n}")
print(f"matched (any)           = {len(matched_titles)}")
print(f"  exact title equality  = {len(exact)}")
print(f"  url match, title diff = {len(url_only)}")
if url_only:
    for t, m in url_only[:10]:
        print(f"    {t!r} -> wd title {m['wd_title']!r}")
print(f"unmatched               = {len(unmatched)}")
print()

# dedupe by item (one title could map to the same item? no - 1:1)
items = {}
for t, m in exact + url_only:
    items.setdefault(m["item"], m)
print(f"distinct Wikidata items = {len(items)}")
print()

den = len(exact) + len(url_only)
def frac(sel):
    c = sum(1 for m in items.values() if sel(m))
    return c, den, round(100.0 * c / den, 2) if den else 0

c, dd, pc = frac(lambda m: len(m["p279q"]) > 0)
print(f"P279 coverage           = {c}/{dd} = {pc}%")
c, dd, pc = frac(lambda m: len(m["altsZh"]) > 0)
print(f"altLabel zh coverage    = {c}/{dd} = {pc}%")
c, dd, pc = frac(lambda m: len(m["altsAny"]) > 0)
print(f"altLabel any coverage   = {c}/{dd} = {pc}%")
print()
# cross-tab
both = sum(1 for m in items.values() if len(m["p279q"]) > 0 and len(m["altsZh"]) > 0)
p_only = sum(1 for m in items.values() if len(m["p279q"]) > 0 and len(m["altsZh"]) == 0)
a_only = sum(1 for m in items.values() if len(m["p279q"]) == 0 and len(m["altsZh"]) > 0)
neither = sum(1 for m in items.values() if len(m["p279q"]) == 0 and len(m["altsZh"]) == 0)
print(f"P279 & zh-alias         = {both}")
print(f"P279 only               = {p_only}")
print(f"zh-alias only           = {a_only}")
print(f"neither                 = {neither}")
print()
# P279 count distribution
from collections import Counter
cnt = Counter(len(m["p279q"]) for m in items.values())
print("P279 count distribution:", dict(sorted(cnt.items())))
altc = Counter(len(m["altsAny"]) for m in items.values())
print("altLabel(any) count distribution:", dict(sorted(altc.items())[:12]))
print()
print("join coverage = %d/%d = %.2f%%" % (den, n, 100.0 * den / n))
print("P279 among ALL sampled = %d/%d = %.2f%%" %
      (sum(1 for m in items.values() if len(m["p279q"]) > 0), n, 100.0 * sum(1 for m in items.values() if len(m["p279q"]) > 0) / n))
print("zh-alias among ALL sampled = %d/%d = %.2f%%" %
      (sum(1 for m in items.values() if len(m["altsZh"]) > 0), n, 100.0 * sum(1 for m in items.values() if len(m["altsZh"]) > 0) / n))

json.dump({"unmatched": unmatched, "exact": len(exact), "urlonly": len(url_only),
           "n_sample": n, "n_matched": den},
          open("/tmp/wkpd-research/unmatched.json", "w", encoding="utf-8"),
          ensure_ascii=False, indent=1)
