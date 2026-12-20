import json, urllib.parse

m = json.load(open('/tmp/wkpd-research/matches.json', encoding='utf-8'))['matches']
cc = json.load(open('/tmp/wkpd-research/crosscheck.json', encoding='utf-8'))

def clean(l):
    return [x for x in l if x.strip()]

n = agree_p279 = agree_title = 0
mism = []
for row in m:
    qid = row["item"].rsplit("/", 1)[-1]
    c = cc.get(qid)
    if not c:
        continue
    n += 1
    sp = len(clean(row["p279q"])) > 0
    ap = c["n_p279"] > 0
    if sp == ap:
        agree_p279 += 1
    else:
        mism.append((row["wd_title"], qid, len(clean(row['p279q'])), c["n_p279"]))
    if c["sitelink_title"] == row["wd_title"]:
        agree_title += 1

print(f"cross-checked items: {n}")
print(f"  P279 presence agrees: {agree_p279}/{n} = {100*agree_p279/n:.2f}%")
print(f"  sitelink title agrees: {agree_title}/{n} = {100*agree_title/n:.2f}%")
print("  P279 mismatches (title, qid, sparql_n, api_n):")
for x in mism[:20]:
    print("   ", x)

sample = json.load(open('/tmp/wkpd-research/sample.json', encoding='utf-8'))['titles']
def wurl(t):
    return "https://zh.wikipedia.org/wiki/" + urllib.parse.quote(t.replace(" ", "_"))
byart = {x["article"]: x for x in m}
exact = sum(1 for t in sample if byart.get(wurl(t)) and byart[wurl(t)]["wd_title"] == t)
print(f"  WD zhwiki sitelink title == sampled title: {exact}/{n}")

# independent alias measurement from Action API (labels-aliases, not skos:altLabel)
def has(langs, pref):
    return any(l == pref or l.startswith(pref + "-") for l in langs)
n_alias_any = sum(1 for q, c in cc.items() if c["n_aliases"] > 0)
n_alias_zh = sum(1 for q, c in cc.items() if has(c["alias_langs"], "zh"))
n_p279 = sum(1 for q, c in cc.items() if c["n_p279"] > 0)
print()
print(f"Action API independent: n_p279 = {n_p279}/{n} = {100*n_p279/n:.2f}%")
print(f"Action API independent: aliases(any) = {n_alias_any}/{n} = {100*n_alias_any/n:.2f}%")
print(f"Action API independent: aliases(zh*) = {n_alias_zh}/{n} = {100*n_alias_zh/n:.2f}%")
# badtitle (redlinked sitelinks)
n_bad = sum(1 for q, c in cc.items() if c["badtitle"])
print(f"  items whose zhwiki sitelink is a redlink/badtitle: {n_bad}")
