#!/usr/bin/env python3
"""建好 Hub 上的仓库和 Trusted Publisher —— 一次性的引导，之后流水线走 OIDC。

**为什么要有这个脚本。** 每种语言一个仓库（许可证是「版本」的属性，一个仓只有一个
许可证字段），而 Trusted Publisher 是**按仓库**配的 —— 十种语言就是十次。

**能不能用 OIDC 自己引导自己？不能。** 实测（`hf-oidc.yml` 那个探针）：

- 交换的 `resource` 必须是一个**已经配了 publisher** 的仓库 —— 鸡生蛋。
- 组织名不能当 resource（`invalid_grant: User 'wkpd-dev' not found`）；
  账号级的 CI/CD identity 即使配了也是**只读**的。
- 用已有仓的 OIDC token 去给别人建仓、加 publisher → 403 / 401。

**所以引导要的是一个用户 token，不是流水线的那个。** 它只在引导时跑一次，
token 从环境变量读，**不进仓库、不进日志、不进流水线**。跑完之后，流水线自己
用 OIDC 换 token，一个 key 都不需要存。

用法：

    HF_TOKEN=hf_xxx HF_OWNER=wkpd-dev python3 scripts/bootstrap-hub.py --dry-run
    HF_TOKEN=hf_xxx HF_OWNER=wkpd-dev python3 scripts/bootstrap-hub.py

**⚠️ 这个脚本会改动 Hub 上的东西**：建仓、加 publisher。加过的不会重复加
（先查再建）。publisher 里的 claims 指向本仓库的月度流水线。
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request

from huggingface_hub import HfApi
from huggingface_hub.errors import RepositoryNotFoundError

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

    api = HfApi(token=token)
    languages = options.lang or LANGUAGES
    failures = 0

    for language in languages:
        repo = f"{owner}/wkp-{language}"
        print(f"--- {repo} ---")

        # 1. 仓库在不在。
        try:
            api.repo_info(repo_id=repo, repo_type="dataset")
            print("  the repository is there")
        except RepositoryNotFoundError:
            if options.dry_run:
                print("  would create the repository")
            else:
                try:
                    api.create_repo(
                        repo_id=repo,
                        repo_type="dataset",
                        private=False,
                        exist_ok=True,
                    )
                    print("  created the repository")
                except Exception as exc:
                    print(f"  could not create it: {type(exc).__name__}: {exc}")
                    failures += 1
                    continue
        except Exception as exc:
            print(f"  the token cannot see {repo}: {type(exc).__name__}: {exc}")
            failures += 1
            continue

        # 2. publisher 在不在。
        path = f"/api/datasets/{repo}/settings/trusted-publishers"
        status, info = call(token, "GET", path)
        existing = info if status == 200 and isinstance(info, list) else []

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
            identifier = info.get("id") if isinstance(info, dict) else info
            print(f"  added a publisher: {identifier}")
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
