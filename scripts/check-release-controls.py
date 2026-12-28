#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Read the public repository's release controls. No deployment or publishing."""
import argparse
import json
import os
import re
import sys
import urllib.request


def check(get, tag_object=None, commit=None):
    errors = []
    rules = get("rules/branches/main")
    if not any(r["type"] == "pull_request" for r in rules):
        errors.append("Require pull requests on main")
    if not any(r["type"] == "required_status_checks" and any(
            c["context"] == "CI passed" for c in r["parameters"]["required_status_checks"]
    ) for r in rules):
        errors.append("Require CI passed on main")

    # Accept explicit release patterns or all tags. An exclusion could make
    # the intended release writable, so require an unambiguous rule.
    restrictions = set()
    for summary in get("rulesets?includes_parents=true&per_page=100"):
        if summary["target"] != "tag" or summary["enforcement"] != "active":
            continue
        rule = get(f"rulesets/{summary['id']}")
        refs = rule["conditions"]["ref_name"]
        if not refs["exclude"] and set(refs["include"]) & {"refs/tags/v*", "refs/tags/*", "~ALL"}:
            restrictions.update(r["type"] for r in rule["rules"])
    missing = {"creation", "update", "deletion"} - restrictions
    if missing:
        errors.append("Restrict v* tags with active rules for " + ", ".join(sorted(missing)))

    env = get("environments/crates-io")
    if not any(r["type"] == "required_reviewers" and r.get("reviewers")
               for r in env["protection_rules"]):
        errors.append("Require a reviewer for crates-io")
    policy = env.get("deployment_branch_policy") or {}
    if not policy.get("custom_branch_policies") or policy.get("protected_branches"):
        errors.append("Use custom tag-only deployment rules for crates-io")
    else:
        data = get("environments/crates-io/deployment-branch-policies?per_page=100")
        if data["total_count"] != 1 or [(p["type"], p["name"]) for p in data["branch_policies"]] != [("tag", "v*")]:
            errors.append("Allow only the tag pattern v* in crates-io")

    if tag_object:
        tag = get("git/tags/" + tag_object)
        if not tag["verification"]["verified"]:
            errors.append("GitHub did not verify the annotated tag signature")
        if tag["object"]["type"] != "commit" or tag["object"]["sha"] != commit:
            errors.append("Annotated tag does not directly reference the checked-out commit")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", "tomtom215/quack-rs"))
    parser.add_argument("--tag-object")
    parser.add_argument("--commit")
    args = parser.parse_args()
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", args.repo):
        parser.error("expected owner/repository")
    if (args.tag_object, args.commit) != (None, None) and not all(
            re.fullmatch(r"[0-9a-f]{40}", x or "") for x in [args.tag_object, args.commit]):
        parser.error("provide both full tag-object and commit SHAs")

    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")

    def get(path):
        url = f"https://api.github.com/repos/{args.repo}/{path}"
        headers = {
            "User-Agent": "quack-rs release verification",
            "Accept": "application/vnd.github+json",
        }
        if token:
            headers["Authorization"] = f"Bearer {token}"
        req = urllib.request.Request(url, headers=headers)
        with urllib.request.urlopen(req, timeout=20) as response:
            return json.load(response)

    try:
        issues = check(get, args.tag_object, args.commit)
    except (OSError, KeyError, TypeError, ValueError) as error:
        sys.exit(f"Cannot verify release controls ({error})")
    if issues:
        sys.exit("\n".join(issues))
    print("GitHub checks passed. Confirm ruleset bypass actors and both crates.io publishers separately.")


if __name__ == "__main__":
    main()
