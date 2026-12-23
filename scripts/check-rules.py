#!/usr/bin/env python3
"""Fail on mistakes that came back after they were fixed. Each message says what to do instead.

Usage: check-rules.py guards            no new state that catches a caller's misuse
       check-rules.py ci                CI and the Docker images fetch only what is pinned
Every command takes --root DIR to check another checkout.
"""
import argparse
from pathlib import Path
import re
import sys

# State that library code keeps today, by file. Lower a number when you remove one. Raise none: a new entry
# means a check on each call, which costs time on hot paths. Say in the doc comment what the caller must not do.
GUARD_SHAPES = re.compile(r"thread_local!|AtomicBool|try_borrow|Cell<bool>|ThreadId|thread::current")
GUARDS_TODAY = {
    "code-gen/src/common.rs": 15,
    "code-gen/src/lib.rs": 4,
    "ergo-aeron/src/archive/mod.rs": 4,
    "ergo-aeron/src/client/mod.rs": 6,
    "ergo-aeron/src/media_driver/mod.rs": 4,
}
LIBRARY = ("code-gen/src", "ergo-aeron/src", "ergo-aeron-sys/src", "ergo-aeron-driver/src")

CI_RULES = [
    (re.compile(r"\b(macos|ubuntu|windows)-latest\b"),
     "name the runner's version, such as macos-26: `latest` changes by itself and can have a long queue"),
    (re.compile(r"\bgradlew\b"),
     "do not build Aeron's Java here: scripts/prepare-archive.sh downloads the published jar and checks its SHA-256"),
    (re.compile(r"\buses:\s+(?!\./)\S+@(?![0-9a-f]{40}\b)"),
     "pin the action to a full commit and put its version in a comment"),
]
CI_FILES = (".github/workflows/*.yml", "scripts/*.sh", "docker-samples/**/Dockerfile", "docker-samples/**/*.sh",
            "scripts/*.Dockerfile")

def guards(root):
    found = {}
    for folder in LIBRARY:
        for path in sorted((root / folder).rglob("*.rs")):
            name = path.relative_to(root).as_posix()
            if "/generated/" in name or "test" in name:
                continue
            lines = [n for n, line in enumerate(path.read_text().splitlines(), 1)
                     if GUARD_SHAPES.search(line) and not line.lstrip().startswith("//")]
            if lines:
                found[name] = lines
    problems = []
    for name, lines in found.items():
        allowed = GUARDS_TODAY.get(name, 0)
        if len(lines) > allowed:
            problems.append(f"{name}: {len(lines)} lines keep a flag or per-thread state, {allowed} are allowed "
                            f"(lines {', '.join(map(str, lines))}). Add no check that catches a caller's misuse: "
                            "state the rule in the doc comment")
    return problems


def ci(root):
    problems = []
    for pattern in CI_FILES:
        for path in sorted(root.glob(pattern)):
            for number, line in enumerate(path.read_text().splitlines(), 1):
                if line.lstrip().startswith("#"):
                    continue
                problems += [f"{path.relative_to(root)}:{number}: {advice}\n    {line.strip()}"
                             for rule, advice in CI_RULES if rule.search(line)]
    return problems


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("rule", choices=["guards", "ci"])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    args = parser.parse_args()
    problems = {"guards": guards, "ci": ci}[args.rule](args.root)
    for problem in problems:
        print(problem, file=sys.stderr)
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
