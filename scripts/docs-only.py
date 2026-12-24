#!/usr/bin/env python3
"""Say whether a change only edits documentation, so that CI can skip the jobs that only build and test code.

Prints docs_only=true or docs_only=false for $GITHUB_OUTPUT. When unsure, and on any error, it is false.
"""
import json
import os
import re
import subprocess
import sys

# A page that a skipped job depends on must not match
DOCS = re.compile(r"((docs|book/src)/.*|(.*/)?README(-targets)?|BENCHMARKS|BUILD|CHANGELOG|CONTRIBUTING|RELEASING)\.md")


def output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def base():
    """The commit that was tested and that this one is compared with, or None."""
    event = os.environ["GITHUB_EVENT_NAME"]
    if event == "pull_request" and os.environ["GITHUB_BASE_REF"] == "main":
        return os.environ["PR_BASE"]
    if event == "push" and os.environ["GITHUB_REF"] == "refs/heads/main":
        # Not the commit before the push: a push cancels the run of the one before it, so that one can be untested
        query = "actions/workflows/ci.yml/runs?branch=main&status=success&per_page=100"
        runs = json.loads(output("gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{query}"))["workflow_runs"]
        green = {run["head_sha"] for run in runs if run["event"] in ("push", "workflow_dispatch")}
        return next((commit for commit in output("git", "rev-list", "HEAD").split() if commit in green), None)
    return None


def docs_only(commit):
    """True when every change since `commit` edits a documentation file: none is added, removed or renamed."""
    fields = output("git", "diff", "--raw", "-z", "--no-renames", "--ignore-submodules=none", commit, "HEAD", "--")
    fields = fields.split("\0")[:-1]
    # Each change is ":<old mode> <new mode> <old id> <new id> <status>" and then its path
    return bool(fields) and all(
        info.startswith(":100644 100644 ") and info.endswith(" M") and DOCS.fullmatch(path)
        for info, path in zip(fields[::2], fields[1::2]))


def main():
    commit, answer = None, False
    try:
        commit = base()
        answer = bool(commit) and docs_only(commit)
    except Exception as error:  # whatever went wrong, run every job
        print(f"::warning::cannot tell what changed, so every job runs: {error}", file=sys.stderr)
    print(f"compared with {commit}", file=sys.stderr)
    print(f"docs_only={str(answer).lower()}")


if __name__ == "__main__":
    main()
