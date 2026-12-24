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
        self.rules("guards", {"ergo-aeron/src/client/new.rs": "#[cfg(test)]\nmod tests {\n    static N: AtomicU32 = X;\n}\n"}, None)
        for field in ("frozen: AtomicBool,", "busy: Cell<u8>,", "pub(crate) owner: RefCell<Option<u64>>,",
                      "state: std::sync::atomic::AtomicU8,", "static BUSY: AtomicU8 = AtomicU8::new(0);",
                      "in_callback: std::sync::Mutex<bool>,", "owner: RwLock<Option<u64>>,", "seen: OnceLock<u64>,"):
            self.rules("guards", {"ergo-aeron/src/client/new.rs": f"struct Context {{\n    {field}\n}}\n"}, "client/new.rs")

    def test_name_rule(self):
        source = "code-gen/src/generator.rs"
        tests = '#[cfg(test)]\nmod tests {\n    const NAME: &str = "aeron_errmsg";\n}\n'
        prefix = 'fn a() {\n    // "aeron_errmsg"\n    name.starts_with("aeron_async_")\n}\n'
        self.rules("names", {source: tests + prefix, "code-gen/src/c_facts.rs": '("aeron_errmsg", &[]),\n'}, None)
        for line in ['if method.fn_name == "aeron_errmsg" {', 'method.fn_name == "aeron_image_constants"',
                     'self.type_name != "aeron_archive_t"', 'matches!(name, "get_dir" | "set_dir")',
                     'if method.struct_method_name == "errmsg" { return; }',
                     'matches!(&*method.struct_method_name, "poll" | "errmsg")']:
            self.rules("names", {source: tests + f"fn a() {{\n    {line}\n}}\n"}, "generator.rs:6: do not treat ")
        # Any comparison with the name of a method that ergo-aeron has
        wrappers = {"ergo-aeron/src/generated/aeron.rs": "    pub fn position(&self) -> i64 {\n"}
        for line in ['"position" => format_ident!("current_position"),', '"limit" | "position" if owned => {',
                     'if name == "position" {', 'if ["position", "limit"].contains(&name) {',
                     'matches!(name, "limit" | "position")']:
            self.rules("names", {source: f"{line}\n", **wrappers}, "generator.rs:1: do not treat position")
        for line in ['"limit" => format_ident!("position"),', 'if arg.name == "position" {', 'let first = "position";']:
            self.rules("names", {source: f"{line}\n", **wrappers}, None)
        # What every type of a kind has, and a module of the generator
        self.rules("names", {source: 'fn a() {\n    method.struct_method_name == "poll"\n}\n'}, None)
        self.rules("names", {source: "", "code-gen/src/generator/safety_tests.rs": 'const A: &str = "aeron_errmsg";\n',
                             "code-gen/src/generator/docs.rs": 'const A: &str = "aeron_errmsg";\n'}, "generator/docs.rs:1:")

    def test_ci_rule(self):
        workflow = ".github/workflows/ci.yml"
        self.rules("ci", {workflow: f"runs-on: macos-26\n- uses: a/b@{'0' * 40} # v1\n- uses: ./local\n"}, None)
        for line, bad in [("runs-on: macos-latest", "runner's version"), ("- run: ./gradlew jar", "published jar"),
                          ("- uses: a/b@v4", "full commit")]:
            self.rules("ci", {workflow: line + "\n"}, bad)

    def test_blocking_rule(self):
        example, page, docs = "ergo-aeron/examples/new.rs", "docs/new.md", "ergo-aeron/src/client/mod.rs"
        library = """impl AeronAsyncAddPublication {
    #[doc = " Blocks the thread until the operation finishes. In a loop, call [`Self::poll`] on each pass."]
    #[inline]
    pub fn poll_blocking(&self, timeout: Duration) -> Result<AeronPublication, AeronCError> {}
    pub fn poll(&self) -> Result<Option<AeronPublication>, AeronCError> {}
}
impl AeronArchive {
    /// Blocks the thread until the Archive answers.
    pub fn list_fn<F: FnMut(&Recording)>(
        &self,
        f: F,
    ) -> Result<i32, AeronCError> {}
}
impl Aeron {
    /// Blocks the thread while no media driver runs.
    pub fn new(context: &AeronContext) -> Result<Self, AeronCError> {}
}
/// For tests: blocks until the Archive records.
pub fn wait_for_recording(archive: &AeronArchive) {}
"""
        good = """fn main() -> Result<()> {
    // loop { adding.poll_blocking(TIMEOUT) }
    let publication = adding.poll_blocking(TIMEOUT)?;
    std::thread::sleep(SETTLE);
    let client = Aeron::new(&context)?;
    while !publication.is_connected() {
        archive.proxy().list_fn(1);
        proxy.list_fn("poll_blocking(");
        archive
            .proxy()
            .list_fn(id);
        let level = Level::new(&settings);
        sleep(Duration::from_millis(1)).await;
        let path = folder.join("prices");
        for _ in 0..2 { idle.idle(0); }
    }
    archive.list_fn(|_| {})?;
    loop {
        let client = Aeron::new(&context)?; // blocks: a driver runs
    }
}
"""
        self.rules("blocking", {docs: library, example: good, "ergo-aeron/tests/new.rs": "wait_for_recording(&archive);\n",
                                page: "In tests, call `wait_for_recording`.\n```rust\nlet p = adding.poll_blocking(T)?;\n```\n"},
                   None)
        for line in ("let result = adding.poll_blocking(TIMEOUT)?;", "std::thread::sleep(Duration::from_millis(500));",
                     "archive\n        .list_fn(|_| {})?;", "let client = Aeron::new(&context)?;",
                     "let client = Aeron::new(&context)?; // blocks:", "std::thread::park_timeout(Duration::from_millis(1));",
                     "worker.join().unwrap();", "let price = prices.recv()?;", "ready.wait_timeout(guard, T);"):
            for shape in ("fn main() {{\n    loop {{\n    {}\n    }}\n}}\n",
                          "fn main() {{\n    'a: while let Some(x) = next() {{\n    if x {{\n    {}\n    }}\n    }}\n}}\n",
                          "fn main() {{\n    for i in 0..3 {{\n    {}\n    }}\n}}\n",
                          "impl State {{\n    fn step(&mut self) {{\n    {}\n    }}\n}}\n",
                          # The loop calls a function, and that calls the one that waits
                          "fn main() {{\n    loop {{\n    pass();\n    }}\n}}\nfn pass() {{\n    start();\n}}\n"
                          "fn start() {{\n    {}\n}}\n"):
                self.rules("blocking", {example: shape.format(line)}, "ergo-aeron/examples/new.rs:")
        self.rules("blocking", {example: "fn main() {\n    while adding.poll_blocking(T).is_err() {}\n}\n"}, "new.rs:2")
        self.rules("blocking", {example: "let r = wait_for_recording(&archive);\n"}, "for tests only")
        self.rules("blocking", {example: "", page: "```rust\nloop {\n    adding.poll_blocking(T)?;\n}\n```\n"}, "docs/new.md:3")
        self.rules("blocking", {page: "Call `wait_for_recording`.\n"}, "docs/new.md:1")

    def test_changelog_rule(self):
        for text, bad in [("- One\n  - Two\n    goes on\n\n[a]: https://" + "x" * 100, None), ("- " + "x" * 100, "over 100"),
                          ("- One\n  goes on\n  and on", "three lines")]:
            self.rules("changelog", {"CHANGELOG.md": text}, bad)

    def test_blocking_rule_knows_the_conductors_idle_strategy(self):
        # The rule reads the real docs of the method, which the generator writes
        library = "ergo-aeron/src/generated/aeron.rs"
        loop = "fn main() {\n    loop {\n        client.main_idle_strategy(client.main_do_work()?);\n    }\n}\n"
        self.rules("blocking", {library: (SCRIPTS.parent / library).read_text(), "ergo-aeron/examples/new.rs": loop},
                   "ergo-aeron/examples/new.rs:3")

    def git(self, *args):
        cmd = ["git", "-C", self.root, "-c", "user.name=t", "-c", "user.email=t@localhost", *args]
        return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout.strip()

    def test_docs_only(self):
        git = self.git
        gh = self.root / "gh"

        def write(*names):
            """Appends, so that each call is a change."""
            for name in names:
                (self.root / name).parent.mkdir(parents=True, exist_ok=True)
                with (self.root / name).open("a") as file:
                    file.write("line\n")

        def commit(*names):
            write(*names)
            git("add", *names)
            git("commit", "-q", "-m", "x")
            return git("rev-parse", "HEAD")

        def answer(event="pull_request", base="", green=(), ref="refs/heads/main", target="main", ran="push"):
            runs = json.dumps({"workflow_runs": [{"head_sha": sha, "event": ran} for sha in green or []]})
            gh.write_text(f"#!/bin/sh\necho '{runs}'\n" if green is not None else "#!/bin/sh\nexit 1\n")
            gh.chmod(0o755)
            env = {**os.environ, "PATH": f"{self.root}:{os.environ['PATH']}", "GITHUB_EVENT_NAME": event,
                   "GITHUB_REF": ref, "GITHUB_BASE_REF": target, "GITHUB_REPOSITORY": "a/b", "PR_BASE": base}
            out = subprocess.run([sys.executable, "-I", SCRIPTS / "docs-only.py"], cwd=self.root, env=env,
                                 check=True, capture_output=True, text=True).stdout
            self.assertIn(out, ("docs_only=true\n", "docs_only=false\n"))
            return out == "docs_only=true\n"

        git("init", "-q")
        pages = ["README.md", "docs/a.md", "book/src/b/c.md", "ergo-aeron-sys/README-targets.md"]
        (self.root / "link.md").symlink_to("README.md")
        base = commit(*pages, "src/a.rs", "ergo-aeron/notes.md", "link.md")
        self.assertFalse(answer(base=base), "nothing changed")

        def relink():
            (self.root / "link.md").unlink()
            (self.root / "link.md").symlink_to("docs/a.md")

        for case, change, docs_only in [
            ("edited pages", lambda: write(*pages), True),
            ("code", lambda: write("src/a.rs"), False),
            ("a page and code", lambda: write("README.md", "src/a.rs"), False),
            ("a page that is not on the list", lambda: write("ergo-aeron/notes.md"), False),
            ("a new page", lambda: write("docs/new.md"), False),
            ("a removed page", lambda: (self.root / "docs/a.md").unlink(), False),
            ("a renamed page", lambda: (self.root / "docs/a.md").rename(self.root / "docs/z.md"), False),
            ("an executable page", lambda: (self.root / "docs/a.md").chmod(0o755), False),
            ("a symlink", relink, False),
        ]:
            git("reset", "-q", "--hard", base)
            change()
            git("add", "-A", "--", ".", ":!gh")
            git("commit", "-q", "-m", case)
            self.assertEqual(answer(base=base), docs_only, case)

        git("reset", "-q", "--hard", base)
        code = commit("src/a.rs")
        commit("README.md")
        for expected, case in [
            (True, {"base": code}),
            (False, {"base": "0" * 40}),
            (False, {"base": code, "target": "release_1"}),
            (False, {"base": code, "event": "workflow_dispatch"}),
            (True, {"event": "push", "green": [code, base]}),
            (True, {"event": "push", "green": [base, code], "ran": "workflow_dispatch"}),
            # The run of the code push was cancelled, so the code is still untested
            (False, {"event": "push", "green": [base]}),
            (False, {"event": "push", "green": [code], "ran": "pull_request"}),
            (False, {"event": "push", "green": ["0" * 40]}),
            (False, {"event": "push", "green": None}),
            (False, {"event": "push", "green": [code], "ref": "refs/heads/release_1"}),
        ]:
            self.assertEqual(answer(**case), expected, case)

    def test_ci_jobs_decide_about_docs_only(self):
        """A new job goes into `always`, or gets the condition that skips it when only docs change."""
        workflow = (SCRIPTS.parent / ".github/workflows/ci.yml").read_text().partition("\njobs:\n")[2]
        parts = re.split(r"^  ([\w-]+):\n", workflow, flags=re.M)
        jobs = dict(zip(parts[1::2], parts[2::2]))
        always = {"changes", "lint", "inputs", "docs", "test", "docs-rs", "windows"}
        skipped = {name for name, job in jobs.items() if "\n    if: needs.changes.outputs.docs_only != 'true'\n" in "\n" + job}
        self.assertFalse(always & skipped)
        self.assertEqual(set(jobs), always | skipped | {"package"})  # package needs prebuilt, so is skipped with it

    def test_docs_rule(self):
        git = self.git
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
