#!/usr/bin/env python3
"""建好 Hub 上的仓库和 Trusted Publisher —— 一次性的引导，之后流水线走 OIDC。

**为什么要有这个脚本。** 每种语言一个仓库（许可证是「版本」的属性，一个仓只有一个
许可证字段），而 Trusted Publisher 是**按仓库**配的 —— 十种语言就是十次。
仓库本身可以用 API 建，publisher 也有 API，但**只有"别人给的" token 能用**：
用 OIDC 换来的 token 是系统身份，Hub 不让它管理 publisher（文档原话：
"Tokens obtained through an exchange can't add or remove trusted publishers"）。

**所以这个脚本要的是一个用户 token，不是流水线的那个。** 它只在引导时跑一次，
token 从环境变量读，**不进仓库、不进日志、不进流水线**。跑完之后，流水线自己
用 OIDC 换 token，一个 key 都不需要存。

用法：

    HF_TOKEN=hf_xxx HF_OWNER=wkpd-dev python3 scripts/bootstrap-hub.py
    HF_TOKEN=hf_xxx HF_OWNER=wkpd-dev python3 scripts/bootstrap-hub.py --lang zh

**⚠️ 这个脚本会改动 Hub 上的东西**：建仓、加 publisher。加过的不会重复加
（先查再建）。publisher 里的 claims 指向本仓库的月度流水线。
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request

# 十种起步语言。仓库名是 wkp-{lang}。
LANGUAGES = ["en", "zh", "ja", "de", "fr", "ru", "es", "it", "pt", "ar"]

# Trusted Publisher 的 claims —— 必须和 GitHub 发的 id token 对得上。
CLAIMS = {
    "repository": "wkpd-dev/wkpd",
    "branch": "main",
    "workflow": "wikipedia-parquet.yml",
}

ENDPOINT = "https://huggingface.co"


def call(token, method, path, payload=None):
    """发一个请求。返回 (状态码, 解析出来的正文)。"""
    request = urllib.request.Request(
        f"{ENDPOINT}{path}",
        data=json.dumps(payload).encode() if payload is not None else None,
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
        },
        method=method,
    )
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            body = response.read().decode()
            try:
                return response.status, json.loads(body)
            except json.JSONDecodeError:
                return response.status, body
    except urllib.error.HTTPError as error:
        body = error.read().decode()
        try:
            return error.code, json.loads(body)
        except json.JSONDecodeError:
            return error.code, " ".join(body.split())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lang", action="append", help="只做这些语言，可以重复")
    parser.add_argument("--dry-run", action="store_true", help="只看要做什么，不改任何东西")
    options = parser.parse_args()

    token = os.environ.get("HF_TOKEN", "").strip()
    owner = os.environ.get("HF_OWNER", "wkpd-dev").strip()
    if not token:
        print("HF_TOKEN 没有设 —— 这个脚本要一个用户 token。", file=sys.stderr)
        return 1

    languages = options.lang or LANGUAGES
    failures = 0

    for language in languages:
        repo = f"{owner}/wkp-{language}"
        print(f"--- {repo} ---")

        # 1. 仓库在不在。
        status, info = call(token, "GET", f"/api/datasets/{repo}")
        if status == 200:
            print("  the repository is there")
        elif status in (401, 403):
            print(f"  the token cannot see {repo}: {info}")
            failures += 1
            continue
        else:
            if options.dry_run:
                print("  would create the repository")
            else:
                status, info = call(
                    token,
                    "POST",
                    "/api/datasets",
                    {"name": f"wkp-{language}", "organization": owner, "private": False},
                )
                if status in (200, 201):
                    print("  created the repository")
                else:
                    print(f"  could not create it: {status} {info}")
                    failures += 1
                    continue

        # 2. publisher 在不在。
        path = f"/api/datasets/{repo}/settings/trusted-publishers"
        status, info = call(token, "GET", path)
        existing = []
        if status == 200 and isinstance(info, list):
            existing = info
        elif status != 404:
            print(f"  could not read the publishers: {status} {info}")
            failures += 1
            continue

        if existing:
            print(f"  {len(existing)} publisher(s) already there")
            for one in existing:
                print(f"    {one.get('id')}: {one.get('claims') or one.get('subject')}")
            continue

        payload = {"provider": "github-actions", **CLAIMS}
        if options.dry_run:
            print(f"  would add a publisher with {CLAIMS}")
            continue

        status, info = call(token, "POST", path, payload)
        if status in (200, 201):
            print(f"  added a publisher: {info.get('id') if isinstance(info, dict) else info}")
        else:
            print(f"  could not add a publisher: {status} {info}")
            failures += 1

    if failures:
        print(f"\n{failures} of {len(languages)} did not work out")
        return 1
    print("\ndone")
    return 0


if __name__ == "__main__":
    sys.exit(main())
