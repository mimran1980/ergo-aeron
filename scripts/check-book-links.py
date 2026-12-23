#!/usr/bin/env python3
"""Fail on broken relative links, missing anchors (in other pages and in the page itself) or empty Rust blocks in the book.

mdbook builds dead links silently, so `just book-build` runs this on its output.
Usage: check-book-links.py [BOOK_DIR]  (default target/book)
"""
import html
import os
from pathlib import Path
import re
import sys

SKIP = {"print.html", "404.html", "toc.html"}
RUST_BLOCK = re.compile(r'<pre\b[^>]*>\s*<code\b[^>]*class="(?:[^"]*[ ,])?language-rust(?:[ ,][^"]*)?"[^>]*>(.*?)</code>', re.S)


def source_examples(src):
    """Check the include ranges on the pages mdBook actually builds."""
    examples = set()
    count = 0
    for page in re.findall(r'\]\(([^)]+\.md)\)', (src / "SUMMARY.md").read_text()):
        chapter = (src / page).resolve()
        for path, name in re.findall(r'{{#include\s+([^}]+\.rs):([\w-]+)\s*}}', chapter.read_text()):
            source = (chapter.parent / path).resolve()
            lines = source.read_text().splitlines()
            start, end = [[i for i, line in enumerate(lines) if line.strip() == f"// {marker}: {name}"]
                          for marker in ("ANCHOR", "ANCHOR_END")]
            if len(start) != 1 or len(end) != 1 or not "".join(lines[start[0]+1:end[0]]).strip():
                sys.exit(f"{page}: missing, ambiguous or empty include {path}:{name}")
            count += 1
            if source.parent.name == "examples":
                examples.add(source)
    if not examples:
        sys.exit("no Rust examples included in the book")
    print(f"Checked {count} source anchors in the book", file=sys.stderr)
    return sorted(examples)


def anchors(path, cache):
    if path not in cache:
        with open(path, encoding="utf-8", errors="replace") as f:
            cache[path] = set(re.findall(r'\bid="([^"]+)"', f.read()))
    return cache[path]


def main():
    source_examples(Path(__file__).resolve().parents[1] / "book/src")
    root = sys.argv[1] if len(sys.argv) > 1 else "target/book"
    if not os.path.isfile(os.path.join(root, "index.html")):
        sys.exit(f"{root}: no built book (run mdbook build first)")
    cache, broken, checked = {}, [], 0
    rust_blocks, empty = 0, 0
    for directory, _, files in os.walk(root):
        for name in files:
            if not name.endswith(".html") or (directory == root and name in SKIP):
                continue
            page = os.path.join(directory, name)
            with open(page, encoding="utf-8", errors="replace") as f:
                main_part = re.search(r"<main>(.*)</main>", f.read(), re.S)
            if not main_part:
                continue
            # A missing include anchor can still produce a successful mdBook build.
            for number, code in enumerate(RUST_BLOCK.findall(main_part.group(1)), 1):
                rust_blocks += 1
                if not html.unescape(re.sub(r"<[^>]*>", "", code)).strip():
                    print(f"{page}: empty Rust block {number} (check the include anchor)")
                    empty += 1
            for href in re.findall(r'href="([^"]+)"', main_part.group(1)):
                href = html.unescape(href)
                if re.match(r"[a-zA-Z][a-zA-Z0-9+.-]*:", href):
                    continue
                target, _, fragment = href.partition("#")
                if not target and not fragment:
                    continue  # a bare "#" links nowhere
                checked += 1
                # a link of the form "#section" points into the page that holds it
                resolved = os.path.normpath(os.path.join(directory, target)) if target else page
                if not os.path.exists(resolved):
                    broken.append(f"{page}: {href} (missing)")
                elif fragment and resolved.endswith(".html") and fragment not in anchors(resolved, cache):
                    broken.append(f"{page}: {href} (no such anchor)")
    for line in broken:
        print(line)
    print(f"book links: {checked} checked, {len(broken)} broken")
    print(f"Rust blocks: {rust_blocks} checked, {empty} empty")
    return 1 if broken or empty or checked == 0 or rust_blocks == 0 else 0


if __name__ == "__main__":
    sys.exit(main())
