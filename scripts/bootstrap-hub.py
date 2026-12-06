#!/usr/bin/env python3
"""建好 Hub 上的仓库和 Trusted Publisher —— 一次性的引导，之后流水线走 OIDC。

**为什么要有这个脚本。** 每种语言一个仓库（许可证是「版本」的属性，一个仓只有一个
许可证字段），而 Trusted Publisher 是**按仓库**配的。

**能不能用 OIDC 自己引导自己？不能。** 实测（`.github/workflows/hf-oidc.yml` 那个探针）：

| 试的路 | 结果 |
| --- | --- |
| 交换的 resource 是组织名 | `invalid_grant: User 'wkpd-dev' not found` |
| 交换的 resource 是账号 | `No trusted publisher configured for user '…'` |
| 用已有仓的 OIDC token 建别的仓（`POST /api/repos/create`） | **401** |
| 用已有仓的 OIDC token 给别的仓加 publisher | **401** |

原因有三层：交换的 resource 必须是一个**已经配了 publisher** 的仓库（鸡生蛋）；
组织名不能当 resource，而账号级的 CI/CD identity 即使配了也是**只读**的；
换来的 token 是**系统身份**，Hub 不让它管理 publisher。

**所以引导要的是一个用户 token。** 而用户 token 不必是"复制粘贴过来的 PAT"：
`hf auth login` 从浏览器登录，token 存在**自己的机器上**，不进仓库、不进日志、
不进流水线。跑完之后，流水线自己用 OIDC 换 token，一个 key 都不需要存。

**怎么跑：**

    uvx hf auth login                                   # 浏览器登录，token 存在本地
    uv run --with huggingface_hub python3 scripts/bootstrap-hub.py --dry-run
    uv run --with huggingface_hub python3 scripts/bootstrap-hub.py

**⚠️ 这个脚本会改动 Hub 上的东西**：建仓、加 publisher。加过的不会重复加（先查再建）。
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request

from huggingface_hub import HfApi
from huggingface_hub.errors import RepositoryNotFoundError
from huggingface_hub.utils import get_token

# 起步只做中英双语 —— 这两个跑通了，其余八个是重复。
LANGUAGES = ["en", "zh"]

# Trusted Publisher —— 必须和 GitHub 发的 id token 对得上。
#
# The Hub wants the *issuer* and the *claims*, not the provider and the
# fields: the id token says `iss` and `iss`'s claims, and the publisher says
# the same thing in the same words.
ISSUER = "https://token.actions.githubusercontent.com"

# The claims are not plain strings. A claim says what the value must be, and
# the Hub's own publisher on the other repository is written like this:
#
#     "repository": {"kind": "eq", "value": "wkpd-dev/wkpd"}
#
# Sending the bare string is what the Hub answers with "Invalid input".
#
# Only the repository claim. The Hub compares a claim against the id token's
# claim of the same name, and the token says `ref` and `job_workflow_ref`
# rather than `branch` and `workflow` — so a publisher that names "main" does
# not match a token that says "refs/heads/main". The publisher that works has
# only the repository claim, and so does this one.
CLAIMS = {
    "repository": {"kind": "eq", "value": "wkpd-dev/wkpd"},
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

    owner = os.environ.get("HF_OWNER", "wkpd-dev").strip()
    # 优先用环境变量里的 token；没有就用本地存着的那个（`hf auth login` 存的）。
    token = os.environ.get("HF_TOKEN", "").strip() or get_token()
    if not token:
        print(
            "没有 token。先跑 `hf auth login`（浏览器登录，token 存在本地），\n"
            "或者设 HF_TOKEN。",
            file=sys.stderr,
        )
        return 1

    api = HfApi(token=token)
    languages = options.lang or LANGUAGES
    failures = 0

    who = api.whoami()
    print(f"account: {who['name']}")
    print(f"owner  : {owner}")
    # What this account is in the organisation. Creating a repository under a
    # namespace needs the *member's* role there, not a permission on the token.
    orgs = [o.get("name") for o in (who.get("orgs") or [])]
    print(f"organisations : {', '.join(orgs) if orgs else 'none'}")
    print()

    for language in languages:
        repo = f"{owner}/wkpd-{language}"
        print(f"--- {repo} ---")

        # 1. 仓库在不在。名字不对就改名 —— 改名会把 Trusted Publisher
        #    一起带过去（它是仓的设置），所以先改名比先建省事。
        try:
            api.repo_info(repo_id=repo, repo_type="dataset")
            print("  the repository is there")
        except RepositoryNotFoundError:
            older = f"{owner}/wkp-{language}"
            try:
                api.repo_info(repo_id=older, repo_type="dataset")
            except RepositoryNotFoundError:
                older = None

            if older is not None:
                if options.dry_run:
                    print(f"  would rename {older} to {repo}")
                else:
                    try:
                        api.move_repo(older, repo, repo_type="dataset")
                        print(f"  renamed {older} to {repo}")
                    except Exception as exc:
                        print(f"  could not rename {older}: {type(exc).__name__}: {exc}")
                        failures += 1
                        continue
            elif options.dry_run:
                print("  would create the repository")
            else:
                try:
                    # The raw call, not `HfApi.create_repo`: the client got a
                    # 403 from the Hub for the same payload that this sends
                    # and answers with 200. The publisher it is looking for is
                    # per repository, so the repository has to exist first.
                    status, info = call(
                        token,
                        "POST",
                        "/api/repos/create",
                        {
                            "name": f"wkpd-{language}",
                            "organization": owner,
                            "type": "dataset",
                            "private": False,
                        },
                    )
                    if status in (200, 201):
                        print("  created the repository")
                    elif status == 409:
                        print("  the repository is already there")
                    else:
                        print(f"  could not create it: {status} {info}")
                        failures += 1
                        continue
                except Exception as exc:
                    print(f"  could not create it: {type(exc).__name__}: {exc}")
                    print(
                        f"  creating a repository under {owner} needs the Write role in\n"
                        f"  that organisation, not a permission on the token. Add\n"
                        f"  {who['name']} to {owner} with the Write role, or create\n"
                        f"  {repo} by hand and run this again."
                    )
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

        # A publisher is only useful if it matches the token, and one that
        # names claims the token does not carry does not. So the ones that are
        # there are replaced rather than trusted.
        matching = [one for one in existing if one.get("claims") == CLAIMS]
        if matching:
            print(f"  the publisher is there: {matching[0].get('claims')}")
            continue
        for one in existing:
            print(f"  removing a publisher that does not match: {one.get('claims')}")
            identifier = one.get("id") or one.get("publisherId") or one.get("_id")
            if identifier is None:
                continue
            call(token, "DELETE", f"{path}/{identifier}")

        payload = {"issuerUrl": ISSUER, "claims": CLAIMS}
        if options.dry_run:
            print(f"  would add a publisher: {ISSUER} {CLAIMS}")
            continue

        status, info = call(token, "POST", path, payload)
        if status in (200, 201):
            identifier = info.get("id") if isinstance(info, dict) else info
            print(f"  added a publisher: {identifier}")
        else:
            print(f"  could not add a publisher: {status} {info}")
            print(
                f"\n  Do it in the browser instead — it is a minute, and the\n"
                f"  endpoint is not in the documentation:\n"
                f"    https://huggingface.co/{repo}/settings\n"
                f"  Trusted Publishers -> Add\n"
                f"    Provider : GitHub Actions\n"
                f"    repository : {CLAIMS['repository']}\n"
                f"    branch    : {CLAIMS['branch']}\n"
                f"    workflow  : {CLAIMS['workflow']}"
            )
            failures += 1

    if failures:
        print(f"\n{failures} of {len(languages)} did not work out")
        return 1
    print("\ndone")
    return 0


if __name__ == "__main__":
    sys.exit(main())
