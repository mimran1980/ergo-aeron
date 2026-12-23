"""Offline checks for filters, ASan coverage and book examples."""
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent


class Checks(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def script(self, name, *args, ok=True, **env):
        result = subprocess.run(["/bin/bash", SCRIPTS / name, *args], cwd=SCRIPTS.parent,
                                capture_output=True, text=True,
                                env={**os.environ, "PATH": f"{self.root}:{os.environ['PATH']}", **env})
        self.assertEqual(result.returncode == 0, ok, result.stdout + result.stderr)

    def rules(self, rule, files, bad, *args):
        """Run one rule of check-rules.py on a tree with these files, and demand `bad` in its message."""
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        cmd = [sys.executable, "-I", SCRIPTS / "check-rules.py", rule, *args, "--root", self.root]
        result = subprocess.run(cmd, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1 if bad else 0, result.stderr)
        self.assertIn(bad or "", result.stderr)

    def test_filter(self):
        suite = 'echo "test result: ok. $COUNT passed; 0 failed;"; exit "$STATUS"'
        for count, status in [("1", "0"), ("0", "0"), ("1", "1")]:
            self.script("require-tests.sh", "/bin/bash", "-c", suite,
                        COUNT=count, STATUS=status, ok=count == "1" and status == "0")

    def test_asan(self):
        cargo = """if [[ $1 == metadata ]]; then echo "$INVENTORY"; exit; fi
echo "$ASAN_OPTIONS $*" >> "$LOG"
echo "test result: ok. 1 passed; 0 failed;"
"""
        for name, body in [("rustc", 'echo "host: x86_64-unknown-linux-gnu"'), ("cargo", cargo)]:
            path = self.root / name
            path.write_text("#!/bin/bash\nset -eu\n" + body)
            path.chmod(0o755)

        log = self.root / "calls"
        names = sorted(p.stem for p in (SCRIPTS.parent / "ergo-aeron/tests").glob("*.rs"))
        for items in [names, [], names + names, [n for n in names if n != "edge_cases"]]:
            targets = [{"name": n, "kind": ["test"]} for n in items]
            data = json.dumps({"packages": [{"name": "ergo-aeron", "targets": targets}]})
            self.script("test-asan.sh", LOG=log, INVENTORY=data, ok=items == names)
        calls = log.read_text().splitlines()
        for name in names:
            matches = [line for line in calls if f"--test {name} " in line]
            self.assertEqual(len(matches), 1, name)
            leaks = name in {"edge_cases", "client_thread_safety", "client_value_apis", "sys_bindings"}
            self.assertIn(f"detect_leaks={int(leaks)}", matches[0])

    def test_book(self):
        for block, status in [("", 1), (" ", 1), ("fn main() {}", 0)]:
            code = f'<pre><code class="language-rust,ignore">{block}</code></pre>' if block else ""
            (self.root / "index.html").write_text(f'<main><a href="index.html">home</a>{code}</main>')
            cmd = [sys.executable, "-I", SCRIPTS / "check-book-links.py", self.root]
            self.assertEqual(subprocess.run(cmd).returncode, status)

    def test_source_anchor(self):
        sources = runpy.run_path(str(SCRIPTS / "check-book-links.py"))["source_examples"]
        example = SCRIPTS.parent / "ergo-aeron/examples/ipc_hello.rs"
        (self.root / "SUMMARY.md").write_text("- [Example](example.md)")
        page = self.root / "example.md"
        page.write_text("{{#include " + str(example) + ":ipc_hello}}")
        self.assertEqual(sources(self.root), [example])
        page.write_text(page.read_text().replace(":ipc_hello", ":missing"))
        with self.assertRaisesRegex(SystemExit, "missing"):
            sources(self.root)


    def test_compat_table(self):
        samples = SCRIPTS.parent / "docker-samples"
        cases = subprocess.run(["/bin/bash", samples / "compat/run.sh", "--list"], check=True, capture_output=True,
                               text=True).stdout.split()
        rows = "".join(line for line in (samples / "README.md").read_text().splitlines() if line.startswith("|"))
        self.assertEqual(re.findall(r"`(\w+-(?:vendored|libdir))`", rows), cases)

    def test_guard_rule(self):
        self.rules("guards", {"ergo-aeron/src/client/new.rs": "// AtomicBool in a comment\nfn offer() {}\n"}, None)
        self.rules("guards", {"ergo-aeron/src/client/new.rs": "struct Context { frozen: AtomicBool }\n"}, "client/new.rs")

    def test_name_rule(self):
        source = "code-gen/src/generator.rs"
        tests = '#[cfg(test)]\nmod tests {\n    const NAME: &str = "aeron_errmsg";\n}\n'
        prefix = 'fn a() {\n    // "aeron_errmsg"\n    name.starts_with("aeron_async_")\n}\n'
        self.rules("names", {source: tests + prefix, "code-gen/src/c_facts.rs": '("aeron_errmsg", &[]),\n'}, None)
        for line in ['if method.fn_name == "aeron_errmsg" {', 'method.fn_name == "aeron_image_constants"',
                     'self.type_name != "aeron_archive_t"', 'matches!(name, "get_dir" | "set_dir")']:
            self.rules("names", {source: tests + f"fn a() {{\n    {line}\n}}\n"}, "generator.rs:6: do not treat ")

    def test_ci_rule(self):
        workflow = ".github/workflows/ci.yml"
        self.rules("ci", {workflow: f"runs-on: macos-26\n- uses: a/b@{'0' * 40} # v1\n- uses: ./local\n"}, None)
        for line, bad in [("runs-on: macos-latest", "runner's version"), ("- run: ./gradlew jar", "published jar"),
                          ("- uses: a/b@v4", "full commit")]:
            self.rules("ci", {workflow: line + "\n"}, bad)

    def test_blocking_rule(self):
        example = "ergo-aeron/examples/new.rs"
        self.rules("blocking", {example: "archive.poll_for_recording(7, session)?;\nsleep(MILLISECOND).await;\n"
                                         "idle.idle(0);\n",
                                "ergo-aeron/tests/new.rs": "testing::wait_for_recording(&archive, 7, session, TIMEOUT)?;\n",
                                "ergo-aeron/examples/recording_throughput.rs": "wait_for_recording(&archive, 7, 1, TIMEOUT)?;\n"},
                   None)
        for line, bad in [("let r = archive.wait_for_recording(id, publication.session_id(), TIMEOUT)?;", "poll_for_recording"),
                          ("let p = RecordingProgress::resolve(..); use ergo_aeron::testing::RecordingProgressExt;", "for tests only"),
                          ("std::thread::sleep(Duration::from_millis(1));", "idle strategy")]:
            self.rules("blocking", {example: line + "\n"}, bad)
        self.rules("blocking", {example: "", "docs/new.md": "Call `wait_for_recording`.\n"}, "docs/new.md:1")

    def test_docs_rule(self):
        def git(*args):
            subprocess.run(["git", "-C", self.root, "-c", "user.name=t", "-c", "user.email=t@localhost", *args], check=True,
                           capture_output=True)

        page = "Set `isolcpus=2-5` and AERON_DIR, see https://aeron.io/docs/.\n"
        (self.root / "docs").mkdir()
        (self.root / "docs/tuning.md").write_text(page)
        (self.root / "README.md").write_text("## Thanks\n")
        git("init", "-q")
        git("add", ".")
        git("commit", "-q", "-m", "x")
        self.rules("docs", {"docs/tuning.md": "Moved.\n", "docs/other.md": page}, None, "HEAD")
        self.rules("docs", {"docs/other.md": "Shorter.\n"}, "setting: isolcpus", "HEAD")
        self.rules("docs", {"docs/other.md": page, "README.md": "Shorter.\n"}, "README section: Thanks", "HEAD")
        self.rules("docs", {"scripts/docs-dropped.txt": "README section: Thanks | moved to the book | owner, 2026-12-23\n"},
                   None, "HEAD")


if __name__ == "__main__":
    unittest.main()
