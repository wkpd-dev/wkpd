#!/usr/bin/env python3
"""Consolidate all measurements into the final numbers table."""
import json, re, urllib.parse, collections, statistics

def clean(l): return [x for x in l if x.strip()]
def wurl(t): return "https://zh.wikipedia.org/wiki/" + urllib.parse.quote(t.replace(" ", "_"))

sample = json.load(open('/tmp/wkpd-research/sample.json', encoding='utf-8'))
matches = json.load(open('/tmp/wkpd-research/matches.json', encoding='utf-8'))
cross = json.load(open('/tmp/wkpd-research/crosscheck.json', encoding='utf-8'))
diag  = json.load(open('/tmp/wkpd-research/diagnosed.json', encoding='utf-8'))
rej   = json.load(open('/tmp/wkpd-research/rejoin.json', encoding='utf-8'))
strat = json.load(open('/tmp/wkpd-research/strat.json', encoding='utf-8'))

titles = sample['titles']
N = len(titles)
byart = {m['article']: m for m in matches['matches']}

# --- join ---
exact = [t for t in titles if byart.get(wurl(t)) and byart[wurl(t)]['wd_title'] == t]
J1 = len(exact)
unmatched = [t for t in titles if t not in set(exact)]
rejby = {r['title']: r for r in rej}
base_hits = [t for t in unmatched if rejby[t]['found_under_base']]
J2 = J1 + len(base_hits)

# --- P279 / aliases among joinable items (exact-title join) ---
items = [byart[wurl(t)] for t in exact]
D = len(items)
P279 = sum(1 for m in items if clean(m['p279q']))
ALTZH = sum(1 for m in items if clean(m['altsZh']))
ALTANY = sum(1 for m in items if clean(m['altsAny']))

print("=" * 74)
print("FINAL NUMBERS")
print("=" * 74)
print(f"sample N (random zhwiki ns-0 articles) = {N}")
print(f"HTTP requests: MediaWiki {sample['stats']['requests']} | "
      f"SPARQL main {matches['stats']['requests']} | Action API crosscheck 40 | "
      f"diagnostics 9 | rejoin {11} | misc ~60")
print()
print(f"{'metric':38s} {'num':>6s} {'den':>6s} {'pct':>8s}")
print("-" * 74)
print(f"{'1. join coverage (exact title)':38s} {J1:6d} {N:6d} {100*J1/N:7.2f}%")
print(f"{'1b. join coverage (+base-title retry)':38s} {J2:6d} {N:6d} {100*J2/N:7.2f}%")
print(f"{'2. P279 among joinable':38s} {P279:6d} {D:6d} {100*P279/D:7.2f}%")
print(f"{'3a. zh altLabel among joinable':38s} {ALTZH:6d} {D:6d} {100*ALTZH/D:7.2f}%")
print(f"{'3b. any altLabel among joinable':38s} {ALTANY:6d} {D:6d} {100*ALTANY/D:7.2f}%")
print(f"{'2b. P279 over WHOLE sample':38s} {P279:6d} {N:6d} {100*P279/N:7.2f}%")
print(f"{'3c. zh altLabel over WHOLE sample':38s} {ALTZH:6d} {N:6d} {100*ALTZH/N:7.2f}%")
print()
# cross-check
agree = sum(1 for r in matches['matches']
            if (len(clean(r['p279q'])) > 0) == (cross[r['item'].rsplit('/',1)[-1]]['n_p279'] > 0))
print(f"cross-validation (SPARQL vs Action API): P279 presence agrees {agree}/{D}")
print()
# stratification
human = [k for k, v in strat.items() if 'Q5' in v['p31']]
p279set = [k for k, v in strat.items() if v['p279']]
nonh = [k for k in strat if k not in set(human)]
print(f"stratification (P31 fetched for {len(strat)}/{D} items):")
print(f"   human (P31=Q5): {len(human)} = {100*len(human)/len(strat):.2f}% of items")
print(f"   P279 among human items    : {sum(1 for k in human if strat[k]['p279'])}/{len(human)}")
print(f"   P279 among non-human items: {sum(1 for k in nonh if strat[k]['p279'])}/{len(nonh)} = "
      f"{100*sum(1 for k in nonh if strat[k]['p279'])/len(nonh):.2f}%")
print(f"   any P31 (instance of)      : {sum(1 for k,v in strat.items() if v['p31'])}/{len(strat)} = 100%")
print()
# unmatched diagnosis
dg = {x['title']: x for x in diag}
cats = collections.Counter()
for t in unmatched:
    x = dg[t]
    if x['is_redirect']: cats['redirect'] += 1
    elif not x['exists']: cats['missing'] += 1
    elif re.search(r'[（(].{1,25}[）)]\s*$', t): cats['parenthetical qualifier'] += 1
    else: cats['plain article, no item'] += 1
print("unmatched diagnosis (330 titles):")
for k, v in cats.most_common(): print(f"   {k:32s} {v:4d}  ({100*v/len(unmatched):.1f}%)")
print(f"   of the {cats['parenthetical qualifier']} parenthetical ones, "
      f"{len(base_hits)} ARE joinable under the base title -> "
      f"{100*len(base_hits)/max(cats['parenthetical qualifier'],1):.1f}%")
print()
# P31 top classes
print("top P31 (instance of) among joinable items:")
c = collections.Counter()
for v in strat.values():
    for p in v['p31']: c[p] += 1
for k, v in c.most_common(8): print(f"   {k:12s} {v:4d}")
