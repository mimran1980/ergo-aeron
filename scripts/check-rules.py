#!/usr/bin/env python3
"""Fail on mistakes that came back after they were fixed. Each message says what to do instead.

Usage: check-rules.py guards            no new state that catches a caller's misuse
       check-rules.py names             the generator treats no C function or type by name, outside c_facts.rs
       check-rules.py ci                CI and the Docker images fetch only what is pinned
       check-rules.py blocking          no example or page shows a service how to block its loop
       check-rules.py docs [BASE]       a change drops no fact from the docs (default BASE: origin/main)
       check-rules.py changelog         the changelog stays easy to read: short lines, short nested bullets
Every command takes --root DIR to check another checkout.
"""
import argparse
from pathlib import Path
import re
import subprocess
import sys

# State that library code keeps today, by file. Lower a number when you remove one. Raise none: a new entry
# means a check on each call, which costs time on hot paths. Say in the doc comment what the caller must not do.
# A field, static or argument that a shared reference can change, and what asks for the borrow or the thread.
GUARD_SHAPES = re.compile(r"^\s*(pub(\([^)]*\))?\s+)?(static\s+(mut\s+)?)?\w+:\s.*(Cell<|\b(Mutex|RwLock|\w+Lock)<|\bCondvar\b|\bAtomic[A-Z])"
                          r"|thread_local!|try_borrow|ThreadId|thread::current")
GUARDS_TODAY = {
    "code-gen/src/aeron_custom.rs": 5,
    "code-gen/src/common.rs": 16,
    "ergo-aeron/src/media_driver/extensions/congestion.rs": 2,
    "ergo-aeron/src/media_driver/extensions/duty_cycle.rs": 2,
    "ergo-aeron/src/media_driver/extensions/flow.rs": 1,
    "ergo-aeron/src/media_driver/extensions/ports.rs": 1,
    "ergo-aeron/src/media_driver/mod.rs": 1,
    "ergo-aeron/src/windows_paths.rs": 1,
}
LIBRARY = ("code-gen/src", "ergo-aeron/src", "ergo-aeron-sys/src", "ergo-aeron-driver/src")

# A string that is exactly one C name, or its getter or setter. A prefix such as "aeron_async_" is a rule, not a name.
C_NAME = re.compile(r'"((?:aeron|[gs]et)_\w*[a-z0-9]|ifaddrs|iovec|in6?_addr|msghdr|pollfd|sockaddr\w*|timespec)"')
# A method compared with a name that is not one of these, which any C type can have
METHOD_NAME = re.compile(r'struct_method_name\b.*?(?:[!=]=|,)\s*("\w+"(?:\s*\|\s*"\w+")*)')
CONVENTIONS = {"close", "constants", "copy", "from_native", "from_ptr", "get", "new", "poll", "put", "reset", "set"}
# Any other place that compares a name: `name == "x"`, `["x"].contains(&name)`, or a match arm. Only the names of methods
# that ergo-aeron has count. These lines are about arguments, not methods: `arg.name == "x"`, and these words.
COMPARED = re.compile(r'[!=]=|=>|matches!\(|\.contains\(')
ARGUMENT = re.compile(r"\b(?!method\b)\w+\.name\b")
ARGUMENT_NAMES = {"clientd", "errcode", "message", "state"}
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

# People copy examples and pages into services, whose loops must never wait. A call that waits is fine at start-up. In a
# loop, or in a function that a loop calls, it is not. The library's docs say which calls wait: "Blocks the thread".
BLOCKING_FILES = ("README.md", "docs/*.md", "docker-samples/**/*.md", "docker-samples/**/*.rs", "ergo-aeron/examples/**/*.md",
                  "ergo-aeron/examples/**/*.rs", "ergo-aeron/tests/book_snippets.rs", "samples/**/*.rs")
WAITS_IN_LOOP = ("this waits in a loop: use the call that its docs name, and look once on each pass. If it cannot wait here, "
                 "say why at the end of the line, after `// blocks:`")
WAITS_FOR_TESTS = "this waits, for tests only: call poll_for_recording on each pass of the loop"
# A service calls these on each pass, from a loop that can be in another file
PASS = re.compile(r"(poll|step)(_\w+)?")
RUST_TEXT = re.compile(r"""//[^\n]*|/\*.*?\*/|[bc]?r(\#*)".*?"\1|[bc]?"(?:\\.|[^"\\])*"|'(?:\\.[^']*|[^'\\])'""", re.S)
RUST_WORD = re.compile(r"\bfn\s+(\w+)|\b(loop|while|for)\b(?!\s*<)|[{};]|\w+(?=\s*(?:::<[^;{}()]*>)?\()")

ALLOWED_DROPS = "scripts/docs-dropped.txt"
SETTING = re.compile(r"\b(?:AERON|ERGO)_[A-Z0-9_]{3,}\b"          # environment variables
                     r"|\b(?:net|vm|kernel)\.[a-z_]+(?:\.[a-z_]+)*\b"  # sysctl names
                     r"|\b[a-z][a-z0-9_-]{4,}(?==[\w])")              # name=value: kernel options and channel parameters
LINK = re.compile(r"https?://(?!mimran1980\.github\.io|github\.com/mimran1980/ergo-aeron)[^\s)>\"'`\]]+")


def outside_tests(text):
    """The numbered lines that are neither a comment nor an item under #[cfg(test)]."""
    in_test = False
    for number, line in enumerate(text.splitlines(), 1):
        if line == "#[cfg(test)]":
            in_test = True
        elif in_test:
            # rustfmt starts only the end of an item, or an item of one line, in the first column
            in_test = line[:1].isspace() or not line.endswith((";", "}"))
        elif not line.lstrip().startswith("//"):
            yield number, line


def guards(root):
    found = {}
    for folder in LIBRARY:
        for path in sorted((root / folder).rglob("*.rs")):
            name = path.relative_to(root).as_posix()
            if "/generated/" in name or "test" in name:
                continue
            lines = [number for number, line in outside_tests(path.read_text()) if GUARD_SHAPES.search(line)]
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


def methods(root):
    """The names of all functions in the wrappers that the generator writes."""
    return {name for path in (root / "ergo-aeron/src/generated").rglob("*.rs")
            for name in re.findall(r"\bfn (\w+)", path.read_text())}


def c_name(line, known):
    """The C function, type or method that this line of the generator names. `known` are the methods."""
    if found := C_NAME.search(line):
        return found[1]
    compared = [name for names in METHOD_NAME.findall(line) for name in re.findall(r"\w+", names)]
    if COMPARED.search(line) and not ARGUMENT.search(line):
        # What an arm returns is not compared
        compared += known.intersection(re.findall(r'"(\w+)"', line.partition("=>")[0])) - ARGUMENT_NAMES
    return next((name for name in compared if name not in CONVENTIONS), None)


def names(root):
    problems, known = [], methods(root)
    for path in sorted((root / "code-gen/src").rglob("*.rs")):
        if path.name in MAY_NAME or path.name.endswith("_tests.rs"):
            continue
        for number, line in outside_tests(path.read_text()):
            if found := c_name(line, known):
                problems.append(f"{path.relative_to(root)}:{number}: do not treat {found} by its name here. Find a "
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


def documented(root, words, kinds="fn"):
    """The public items whose docs have a line that starts with `words`, each as (type of the impl, name, takes self)."""
    found = set()
    for path in sorted((root / "ergo-aeron/src").rglob("*.rs")):
        owner, marked = "", False
        lines = path.read_text().splitlines()
        for number, line in enumerate(lines):
            if impl := re.match(r"impl\b(?:<.*?>)? (\w+)", line):
                owner = impl[1]
            if re.search(r'(?:///|\[doc = r?")\s*' + words, line):
                marked = True
            elif item := re.match(rf"\s*pub (?:unsafe )?(?:{kinds}) (\w+)", line):
                if marked:
                    signature = " ".join(lines[number:number + 20]).partition("{")[0]
                    takes_self = bool(re.search(r"\(\s*(&\s*)?(mut )?self\b", signature))
                    found.add((owner, item[1], takes_self))
                marked = False
    return found


def code_only(text):
    """Rust without its comments and the text of its strings, at the same places."""
    return RUST_TEXT.sub(lambda found: re.sub(r'[^\n"]', " ", found[0]), text)


def calls_in_loops(code, waits):
    """The places in `code` where `waits` finds a call that runs on each pass of a loop."""
    blocks, head, at_once, places = [], [], {}, {match.start(): match for match in waits.finditer(code)}
    # For each function: its calls of other functions, and its waits, both outside of its own loops
    calls, slow, in_loop = {}, {}, set()

    def where():
        function = next((name for kind, name in reversed(blocks) if kind == "fn"), None)
        after = max((i for i, (kind, _) in enumerate(blocks) if kind == "fn"), default=-1)
        return function, any(kind == "loop" for kind, _ in blocks[after + 1:]) or "while" in head

    for match in sorted([*RUST_WORD.finditer(code), *places.values()], key=lambda match: match.start()):
        function, looping = where()
        if match.start() in places and places[match.start()] is match:
            slow.setdefault(function, []).append(match.start())
            if looping:
                at_once[match.start()] = True
        elif match[1]:
            head = ["fn", match[1]]
        elif match[2]:
            head = [match[2]]
        elif match[0] == "{":
            blocks.append(("fn", head[1]) if head[:1] == ["fn"] else ("loop" if head else "", ""))
            head = []
        elif match[0] == "}":
            if blocks:
                blocks.pop()
        elif match[0] == ";":
            head = []
        elif looping:
            in_loop.add(match[0])
        else:
            calls.setdefault(function, set()).add(match[0])
    # What a loop calls, and what that calls
    reached = {name for name in {*calls, *slow} if name and (name in in_loop or PASS.fullmatch(name))}
    while more := {name for caller in reached for name in calls.get(caller, ())} & {*calls, *slow} - reached:
        reached |= more
    return sorted({*at_once, *(place for name in reached for place in slow.get(name, ()))})


def blocking(root):
    slow = documented(root, "Blocks the thread")
    methods = "|".join(sorted(name for _, name, takes_self in slow if takes_self)) or "-"
    functions = "|".join(sorted(f"{owner}::{name}" for owner, name, takes_self in slow if not takes_self)) or "-"
    # The Archive proxy has requests of the same names, which do not wait
    waits = re.compile(rf"(?<!proxy)(?<!proxy\(\))(?<!\s)\s*\.({methods})\s*\(|\b({functions})\s*\("
                       # The waits of Rust's own library: for a time, a thread, a message or a signal
                       r"|\bsleep\((?![^;]*\)\s*\.await)|\b(?:park|park_timeout|block_on)\s*\("
                       r"|\.(?:join\s*\(\s*\)|(?:recv|recv_timeout|wait|wait_timeout|wait_while)\s*\()")
    for_tests = "|".join(sorted(name for _, name, _ in documented(root, "For tests:", "fn|trait"))) or "-"
    tests_only = re.compile(rf"\b({for_tests})\b")
    problems = []
    for path in sorted(path for pattern in BLOCKING_FILES for path in root.glob(pattern)):
        text = path.read_text()
        name, lines, page = path.relative_to(root).as_posix(), text.splitlines(), path.suffix == ".md"
        found = {number: WAITS_FOR_TESTS for number, line in enumerate(lines, 1)
                 if tests_only.search(line) and not (page and re.search(r"\btest(s|ing)\b", line))}
        # People copy the code of a page, and the parts of a test file that a page shows
        parts = r"^```rust[^\n]*\n(.*?)^```" if page else r"// ANCHOR: \w+\n(.*?)// ANCHOR_END" if "/tests/" in name else r"\A(.*)\Z"
        for part in re.finditer(parts, text, re.S | re.M):
            for place in calls_in_loops(code_only(part[1]), waits):
                # The dot of a method can be on a line of its own
                place += part.start(1) + len(re.match(r"\s*", text[part.start(1) + place:])[0])
                number = text.count("\n", 0, place) + 1
                if not re.search(r"// blocks: \w", lines[number - 1]):
                    found[number] = WAITS_IN_LOOP
        problems += [f"{name}:{number}: {advice}\n    {lines[number - 1].strip()}" for number, advice in sorted(found.items())]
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


def changelog(root):
    problems, bullet = [], 0
    for number, line in enumerate((root / "CHANGELOG.md").read_text().splitlines(), 1):
        if re.match(r"\[[^\]]+\]: ", line):  # the address of a link
            continue
        if len(line) > 100:
            problems.append(f"CHANGELOG.md:{number}: over 100 characters. Say it shorter")
        # A bullet starts with "-". Its other lines are indented
        bullet = 1 if re.match(r"\s*- ", line) else bullet + 1 if bullet and line.startswith(" ") else 0
        if bullet == 3:
            problems.append(f"CHANGELOG.md:{number}: a bullet of three lines. Split it into nested bullets")
    return problems


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("rule", choices=["guards", "names", "ci", "blocking", "docs", "changelog"])
    parser.add_argument("base", nargs="?", default="origin/main")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    args = parser.parse_args()
    rules = {"guards": guards, "names": names, "ci": ci, "blocking": blocking, "changelog": changelog}
    problems = docs(args.root, args.base) if args.rule == "docs" else rules[args.rule](args.root)
    for problem in problems:
        print(problem, file=sys.stderr)
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
