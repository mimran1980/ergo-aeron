#!/usr/bin/env python3
"""Fail on mistakes that came back after they were fixed. Each message says what to do instead.

Usage: check-rules.py guards            no new state that catches a caller's misuse
       check-rules.py names             the generator treats no C function or type by name, outside c_facts.rs
       check-rules.py ci                CI and the Docker images fetch only what is pinned
       check-rules.py blocking          no example or page shows a service how to block its loop
       check-rules.py docs [BASE]       a change drops no fact from the docs (default BASE: origin/main)
Every command takes --root DIR to check another checkout.
"""
import argparse
from pathlib import Path
import re
import subprocess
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

# A string that is exactly one C name, or its getter or setter. A prefix such as "aeron_async_" is a rule, not a name.
C_NAME = re.compile(r'"((?:aeron|[gs]et)_\w*[a-z0-9]|ifaddrs|iovec|in6?_addr|msghdr|pollfd|sockaddr\w*|timespec)"')
# c_facts.rs is the place for names. thread_safety.rs lists the reviewed handles, and docs/thread-safety.md links to it.
# The rest is not generating code: ergo-aeron gets it as it is.
MAY_NAME = ("c_facts.rs", "thread_safety.rs", "common.rs", "aeron_custom.rs", "aeron_custom_archive.rs")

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

# People copy examples and pages into services, whose loops must never wait. For each rule: what to look for, what to
# do instead, and the files that may do it, with the reason.
BLOCKING_RULES = [
    (re.compile(r"\b(wait_for_recording(_id)?|find_counter_id_by_session_blocking|get_recording_id_blocking"
                r"|RecordingProgressExt|RecordingWait)\b"),
     "this waits for a recording, for tests only: call poll_for_recording on each pass of the loop, as the "
     "non_blocking_recording example does",
     {"docs/rusteron-api-changes.md": "lists every call, also those for tests",
      "ergo-aeron/examples/recording_replication.rs": "prepares the source recording, before what it shows",
      "ergo-aeron/examples/recording_throughput.rs": "a measurement: it waits before the clock starts"}),
    (re.compile(r"\bsleep\((?!.*\.await)"),
     "a loop waits with an idle strategy, and paces itself with a timer",
     {"ergo-aeron/examples/embedded_ping_pong.rs": "a measurement: it lets the driver settle before the clock starts",
      "ergo-aeron/examples/reconnect.rs": "only the thread that plays systemd: it starts and kills the server"}),
]
BLOCKING_FILES = ("README.md", "docs/*.md", "docker-samples/**/*.md", "docker-samples/**/*.rs", "ergo-aeron/examples/**/*.md",
                  "ergo-aeron/examples/**/*.rs", "ergo-aeron/tests/book_snippets.rs")

ALLOWED_DROPS = "scripts/docs-dropped.txt"
SETTING = re.compile(r"\b(?:AERON|ERGO)_[A-Z0-9_]{3,}\b"          # environment variables
                     r"|\b(?:net|vm|kernel)\.[a-z_]+(?:\.[a-z_]+)*\b"  # sysctl names
                     r"|\b[a-z][a-z0-9_-]{4,}(?==[\w])")              # name=value: kernel options and channel parameters
LINK = re.compile(r"https?://(?!mimran1980\.github\.io|github\.com/mimran1980/ergo-aeron)[^\s)>\"'`\]]+")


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


def names(root):
    problems = []
    for path in sorted((root / "code-gen/src").glob("*.rs")):
        if path.name in MAY_NAME:
            continue
        in_test = False
        for number, line in enumerate(path.read_text().splitlines(), 1):
            if line == "#[cfg(test)]":
                in_test = True
            elif in_test:
                # rustfmt starts only the end of an item, or an item of one line, in the first column
                in_test = line[:1].isspace() or not line.endswith((";", "}"))
            elif (found := C_NAME.search(line)) and not line.lstrip().startswith("//"):
                problems.append(f"{path.relative_to(root)}:{number}: do not treat {found[1]} by its name here. Find a "
                                "rule in its signature or docs, write the method by hand in aeron_custom.rs, or add a "
                                "fact with its reason to code-gen/src/c_facts.rs and ask for that\n"
                                f"    {line.strip()}")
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


def blocking(root):
    problems = []
    for path in sorted(path for pattern in BLOCKING_FILES for path in root.glob(pattern)):
        name = path.relative_to(root).as_posix()
        for number, line in enumerate(path.read_text().splitlines(), 1):
            problems += [f"{name}:{number}: {advice}\n    {line.strip()}"
                         for rule, advice, allowed in BLOCKING_RULES if name not in allowed and rule.search(line)]
    return problems


def facts(pages):
    """The README's sections, and the settings and links that any page names."""
    found = set()
    for name, text in pages.items():
        if name == "README.md":
            found |= {f"README section: {h}" for h in re.findall(r"^## +(.+?)\s*$", text, re.M)}
        found |= {f"setting: {s}" for s in SETTING.findall(text)}
        found |= {f"link: {u.rstrip('.,;:')}" for u in LINK.findall(text)}
    return found


def is_page(name):
    return name.endswith(".md") and (name.startswith("docs/") or "/" not in name) and name != "CHANGELOG.md"


def docs(root, base):
    def git(*args):
        return subprocess.run(["git", "-C", root, *args], check=True, capture_output=True, text=True).stdout

    names = [n for n in git("ls-tree", "-r", "--name-only", base).splitlines() if is_page(n)]
    before = facts({n: git("show", f"{base}:{n}") for n in names})
    now = facts({p.relative_to(root).as_posix(): p.read_text() for p in root.rglob("*.md")
                 if is_page(p.relative_to(root).as_posix())})
    allowed = root / ALLOWED_DROPS
    agreed = {line.split(" | ")[0].strip() for line in allowed.read_text().splitlines()
              if line.strip() and not line.startswith("#")} if allowed.exists() else set()
    return [f"dropped from the docs: {fact}. Put it back, or ask the owner and add it to {ALLOWED_DROPS}"
            for fact in sorted(before - now - agreed)]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("rule", choices=["guards", "names", "ci", "blocking", "docs"])
    parser.add_argument("base", nargs="?", default="origin/main")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    args = parser.parse_args()
    rules = {"guards": guards, "names": names, "ci": ci, "blocking": blocking}
    problems = docs(args.root, args.base) if args.rule == "docs" else rules[args.rule](args.root)
    for problem in problems:
        print(problem, file=sys.stderr)
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
