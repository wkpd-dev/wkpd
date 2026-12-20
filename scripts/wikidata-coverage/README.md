# wikidata-coverage —— 量 zhwiki 条目在 Wikidata 里的覆盖

这个目录是 [wkpd#12](../../issues/12) 那次测量的**脚本与原始证据**。
数字与结论在那个 issue 里；这里是「怎么量出来的」与「量的那批数据」。

## 结论（详见 issue）

| 取什么 | 覆盖 | 结论 |
|---|---|---|
| sitelink（逐字 join） | 83.5% | 拿，当 join key |
| 中文别名 | 20.6%（任意语言 61.4%） | 拿 |
| P279（is-a） | 8.38% | **不拿** —— 缺的是结构性缺失（个人没有 P279） |

## 脚本

| 文件 | 干什么 |
|---|---|
| `sample.py` | 从 MediaWiki Action API 取随机 zhwiki 正文条目（`list=random`，ns 0），存 `data/sample.json` |
| `sparql_post.py` | WDQS 的 POST 封装：**带说明性 User-Agent**、429 照 `Retry-After` 等、5xx 重试、计请求数 |
| `measure.py` / `measure2.py` | 主测量：把样本标题按 sitelink URL 批量 join Wikidata，取 P279 / `skos:altLabel`（zh 与任意语言），存 `data/matches.json` |
| `crosscheck.py` | **独立的第二条路**：用 Action API 的 `wbgetentities` 重算一遍，与 SPARQL 的结果对账（本次 1670/1670 一致） |
| `diagnose.py` | 诊断对不上的标题为什么对不上（重定向？尾括号限定词？根本无条目？） |
| `probe_aliases.py` / `rejoin.py` | 用**基础标题**（去掉尾括号）重试 join，量能恢复多少 |
| `analyze.py` / `final.py` | 从 `data/matches.json` 汇总出最终那组数 |

## 三个坑（照着做会踩）

1. **`schema:name` 带 `@zh` 语言标签** ⇒ `VALUES ?title { "中国" }` 这种按字面匹配
   **什么都匹配不到** —— 必须按 URL join。
2. **`GROUP_CONCAT` 遇到空的 `OPTIONAL` 返回一个空格，不是空串** —— 会被误读成
   「别名覆盖 100%」。
3. **中文维基的 `标题 (限定词)` 写法**与 Wikidata 存 sitelink 的方式冲突
   （Wikidata 挂在基础标题下）—— 不能字符串截断（`马甲 (西式外套)` → `马甲` 会假阳性），
   要读维基自己的重定向/限定词结构。

## 端点的规矩

WDQS：每客户端（**User-Agent + IP**）每 60 秒 60 秒处理时间、最多 5 个并发、
单查询 60 秒超时、超限 **429 + `Retry-After`**、无视 429 会被临时封禁、
**User-Agent 必须带身份与联系方式**（不合规可能被完全封禁）。

本次实测：约 220 次请求、墙钟约 75 分钟、撞到 2 次 429（各等 120 秒）、零批次丢失。
User-Agent 用的是仓库 issue 地址当 contact —— **没有真人看那个地址**，
要长期跑得换成真邮箱。

## 数据

`data/` 里是量的那批：样本（2000 个标题）、join 结果、Action API 的互验、
未匹配标题的诊断、分层统计与 P279 子图。**都是公开数据**（维基 CC BY-SA / Wikidata CC0）。
