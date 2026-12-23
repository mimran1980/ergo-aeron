"""Offline checks for the lab, including failures that invalidate a sitting."""
import gzip
import io
import subprocess
import sys
import tempfile
import unittest
from collections import Counter
from contextlib import redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import matrix

HERE = Path(__file__).parent


class MatrixTest(unittest.TestCase):
    def test_rotation(self):
        self.assertEqual(len(matrix.ARMS), 8)
        rows = list(matrix.schedule(matrix.REPS))
        for profile in ("A", "B"):
            for mode in ("closed", "open"):
                runs = [arm for _, p, m, arm in rows if (p, m) == (profile, mode)]
                self.assertEqual(len(runs), 72)
                self.assertEqual(set(runs[::9]), set(matrix.ARMS))
                for i in range(0, 72, 9):
                    block = runs[i:i+9]
                    self.assertCountEqual(block, matrix.ARMS + [("control", "shm")])
                    self.assertEqual(block.index(("control", "shm")) - block.index(("rust", "shm")),
                                     1 if i % 2 == 0 else -1)
                n = matrix.count(profile, mode)
                if mode == "open":
                    self.assertGreaterEqual(n * matrix.PROFILES[profile][2], 10**10)
                else:
                    self.assertEqual(n, 20000000)

    def test_pool(self):
        pooled = Counter({10: 9990, 20: 9}) + Counter({500000: 1})
        self.assertEqual(matrix.stats(pooled), [10000, 10, 10, 10, 10, 20, 500000])
        with self.assertRaisesRegex(ValueError, "p99.99"):
            matrix.stats(Counter({10: 9999}))
        with self.assertRaisesRegex(ValueError, "p99.99"):
            matrix.check_samples(Counter({10: 999999}))

    def test_failed_run_keeps_batches(self):
        def samples(dest, *_):
            dest.mkdir()
            if not dest.name.endswith("1"):
                raise TimeoutError("peer stalled")
            return {"header/read": (Counter({-8: 2, 4: 1}), 4)}, {}

        with tempfile.TemporaryDirectory() as tmp, patch.object(matrix, "execute", samples):
            root = Path(tmp)
            (root / "revision").write_text("example-revision\n")
            with self.assertRaises(TimeoutError):
                matrix.collect(root, matrix.micro_runs(["rust"]), "host")
            self.assertEqual(len(list(root.glob("*/invalid.json"))), 3)
            output = (root / "table.md").read_text()
            self.assertIn("Comparison revision example-revision", output)
            self.assertIn("|header/read|1|-1.0000|-1.0000|-1.0000|", output)
            self.assertNotIn("p99", output)

    def test_retry(self):
        runs = [(i, "A", "open", ("rust", "shm")) for i in (1, 2)]
        for failures in (1, 2):
            attempts = []

            def samples(dest, *_):
                dest.mkdir()
                attempts.append(dest.name)
                if len(attempts) <= failures:
                    with patch.object(matrix.subprocess, "check_output", return_value=dest.name):
                        matrix.tracing(False, dest)
                return {"rtt": ({100: 1000000}, 1)}, dict(elapsed_ns=10**10,
                    worst=[dict(index=0, ns=100, cause="unexplained")])

            with self.subTest(failures=failures), tempfile.TemporaryDirectory() as tmp, \
                    patch.object(matrix, "execute", samples), patch.object(matrix, "checkpoint") as save:
                root = Path(tmp)
                if failures == 2:
                    with self.assertRaisesRegex(ValueError, "trace"):
                        matrix.collect(root, runs, "host")
                else:
                    matrix.collect(root, runs, "host")
                first = "A-open-rust-shm-1"
                self.assertEqual(attempts, [first, first + "-retry", "A-open-rust-shm-2"])
                for i, name in enumerate(attempts[:failures]):
                    trace = root / name / "trace.txt"
                    self.assertEqual(trace.read_text(), name)
                    files = save.call_args_list[i+1].args[1]
                    self.assertIn(trace, files)
                    self.assertEqual(files[-1], root / name / "invalid.json")
                output = (root / "table.md").read_text()
                self.assertIn(first, output)
                self.assertIn("invalid", output)
                self.assertIn("missing or overrun scheduler trace", output)
                self.assertIn("retry passed" if failures == 1 else "retry invalid", output)
                good = 3 - failures
                self.assertIn(f"|A-open-rust-shm|{good}|{good * 1000000}|", output)
                with patch.object(matrix, "REPS", 0), patch.object(matrix, "MICRO_REPS", 1), \
                        redirect_stdout(io.StringIO()):
                    if failures == 2:
                        with self.assertRaisesRegex(ValueError, "incomplete"):
                            matrix.pool([root])
                    else:
                        matrix.pool([root])

    def test_reclaimed_node(self):
        # Exchange actual acknowledgements, then cut the next file short.
        code = """
import gzip, os, sys
import matrix as m
m.RESULTS = m.Path(sys.argv[1])
os.dup2(1, 3)
os.dup2(0, 4)
os.environ["LAB_STREAM"] = "1"
info = m.RESULTS / "info.txt"
info.write_text(sys.argv[2])
m.checkpoint(m.RESULTS, [info])
for name in ["rust", "control"]:
    run = m.RESULTS / ("A-closed-" + name + "-shm-1")
    run.mkdir()
    hist = run / "rtt.csv.gz"
    n = int(sys.argv[3]) + (name == "control")
    with gzip.open(hist, "wt") as out:
        print("ns_divide_by_1,count", file=out)
        print(f"{n},1000000", file=out)
    marker = run / "run.json"
    m.write_json(marker, dict(label=run.name[:-2], rep=1, operations=["rtt"], elapsed_ns=10**9,
                              worst=[dict(index=0, ns=n, cause="unexplained")]))
    m.checkpoint(run, [hist, marker])
os.write(3, b"50 lost/run.json\\nshort")
sys.exit(1)
"""
        with tempfile.TemporaryDirectory() as tmp:
            roots = []
            for host, ns in [("node-a", "100"), ("node-b", "110")]:
                src = Path(tmp) / (host + "-src")
                src.mkdir()
                dest = Path(tmp) / host
                roots.append(dest)
                with self.assertRaises(OSError):
                    matrix.receive(dest, [sys.executable, "-B", "-c",
                        f"import sys; sys.path.insert(0, {str(Path(matrix.__file__).parent)!r})\n" + code,
                        str(src), host, ns])
                self.assertFalse((dest / "lost/run.json").exists())
                self.assertIn("noise floor", (dest / "table.md").read_text())
            output = io.StringIO()
            with redirect_stdout(output), self.assertRaisesRegex(ValueError, "incomplete"):
                matrix.pool(roots)
            self.assertIn("|A-closed-rust-shm|2|2000000|100|100|110|110|110|110|", output.getvalue())
            self.assertIn("2 absolute paired p50 gaps, mean 1.00", output.getvalue())

    def test_output(self):
        runs = [(i, "B", "open", ("rust", "shm")) for i in (1, 2)]

        def samples(dest, *_):
            dest.mkdir()
            first = dest.name.endswith("1")
            counts = Counter({101: 400000, 102 if first else 999: 400000, 103: 400000})
            return {"rtt": (counts, 1)}, dict(elapsed_ns=10**10, start_ns=10,
                worst=[dict(index=2 if first else 1, due_ns=12, ns=max(counts), cause="unexplained")])

        with tempfile.TemporaryDirectory() as tmp, patch.object(matrix, "execute", samples):
            root = Path(tmp)
            matrix.collect(root, runs, "test host")
            output = (root / "table.md").read_text()
            self.assertIn("|2400000|101|102|999|999|999|999|", output)
            self.assertIn("B-open-rust-shm-2 [1]", output)
            self.assertIn("102–103", output)
            self.assertIn("shared host", output)
            with gzip.open(root / "B-open-rust-shm-1/rtt.csv.gz", "rt") as hist:
                self.assertEqual(hist.read().splitlines()[1:], ["101,400000", "102,400000", "103,400000"])

    def test_isolation(self):
        siblings = {i: str(i) for i in range(2, 6)}
        matrix.isolation("2-5", "2,3,4,5", siblings)
        for isolated, tickless, pair in [("2-4", "2-5", "2"), ("2-5", "", "2"),
                                         ("2-5", "2-5", "0,2"), ("2-5", "2-5", "2-3")]:
            with self.assertRaises(ValueError):
                matrix.isolation(isolated, tickless, {**siblings, 2: pair})
        with self.assertRaisesRegex(ValueError, "LOC"):
            matrix.check_ticks({f"cpu{i}": {"irq.LOC": 1000} for i in range(2, 5)}, 1)

    def test_before_install(self):
        script = (HERE / "matrix.sh").read_text()
        self.assertLess(script.index('vm.sh" tune'), script.index("--isolation"))
        for step in ("apt-get", "rustc -vV", "cargo build"):
            self.assertLess(script.index("--isolation"), script.index(step))

    def test_interrupts(self):
        before = """     CPU0 CPU1 CPU2 CPU3 CPU4 CPU5 CPU6 CPU7
 35:  0 0 8 9 7 0 0 0 PCI-MSI nvme0q2
LOC: 12 3 1 2 3 4 5 6 Local timer interrupts
RES:  1 0 0 0 0 0 0 0 Rescheduling interrupts
"""
        after = """      CPU0 CPU1 CPU2 CPU3 CPU4 CPU5 CPU6 CPU7
 35:  1 1 8 9 7 1 2 1 PCI-MSI nvme0q2
LOC: 14 4 2 3 4 4 5 6 Local timer interrupts
RES:  1 0 2 3 4 0 0 0 Rescheduling interrupts
"""
        stat = "".join(f"cpu{i} 0 0 0 0 0 0 0 0\n" for i in range(8))

        def snapshot(sample):
            with patch.object(Path, "read_text", side_effect=[stat, sample]):
                return matrix.snapshot({})

        start = snapshot(before)
        matrix.check_irqs(matrix.counter_delta(start, snapshot(after)))
        for cpu in (2, 3, 4):
            fields = after.splitlines()[1].split()
            fields[cpu + 1] = str(int(fields[cpu + 1]) + 1)
            end = snapshot(after.replace(after.splitlines()[1], " ".join(fields)))
            with self.assertRaisesRegex(ValueError, f"cpu{cpu}.*35"):
                matrix.check_irqs(matrix.counter_delta(start, end))

    def test_irq_pinning(self):
        script = (HERE / "harness/vm.sh").read_text().split("<<'IRQ'\n")[1].split("\nIRQ")[0]
        with tempfile.TemporaryDirectory() as tmp:
            irq = Path(tmp) / "35"
            irq.mkdir()
            (irq / "effective_affinity_list").write_text("3\n")
            (Path(tmp) / "36/smp_affinity_list").mkdir(parents=True)
            subprocess.run(["/bin/bash", "-eu", "-c", script.replace("/proc/irq", tmp)],
                           check=True, capture_output=True)
            self.assertEqual((irq / "smp_affinity_list").read_text(), "0,1\n")

    def test_attribution(self):
        trace = "ping-9 [002] d...  1.000003: irq_noise: local_timer:236 start 1.000001860 duration 1140 ns"
        self.assertEqual(matrix.cause(trace, 1000001000, 3000), "interrupt")
        self.assertEqual(matrix.cause(trace, 2000001000, 3000), "unexplained")
        self.assertEqual(matrix.cause(trace.replace("002", "005"), 1000001000, 3000), "unexplained")
        self.assertEqual(matrix.cause(trace.replace("irq_noise", "sched_switch"), 1000001000, 3000),
                         "preemption")
        vm = (HERE / "harness/vm.sh").read_text()
        for setting in ("3c >tracing_cpumask", "5 >osnoise/cpus", "OSNOISE_WORKLOAD >osnoise/options"):
            self.assertIn("echo " + setting, vm)
        host = "osnoise-9 [005] d... 1.000003: sample_threshold: start 1.000001860 duration 1140 ns interferences 0"
        self.assertEqual(matrix.cause(host, 1000001000, 3000), "host")
        self.assertEqual(matrix.cause(host.replace("interferences 0", "interferences 1"),
                                     1000001000, 3000), "unexplained")

    def test_trace_integrity(self):
        stats = "overrun: 0\ncommit overrun: 0\ndropped events: 0\n"
        trace = "sched_switch:\n" + stats * 4
        with tempfile.TemporaryDirectory() as tmp, patch.object(matrix.subprocess, "check_output", return_value=trace):
            self.assertEqual(matrix.tracing(False, Path(tmp)), trace)
        for broken in ("", trace.replace("overrun: 0", "overrun: 1"), trace.replace("sched_switch:", "")):
            with tempfile.TemporaryDirectory() as tmp, patch.object(matrix.subprocess, "check_output", return_value=broken):
                with self.assertRaisesRegex(ValueError, "trace"):
                    matrix.tracing(False, Path(tmp))
                self.assertEqual((Path(tmp) / "trace.txt").read_text(), broken)

    def test_release_handshake(self):
        for ready in ("ready NDEBUG", "ready debug_assertions=false"):
            debug = SimpleNamespace(stdout=io.BytesIO(b"ready debug_assertions=true\n"), args=["peer"])
            with self.assertRaisesRegex(RuntimeError, "debug_assertions=true"):
                matrix.check_stage(debug, ready)

    def test_call_order(self):
        builds = [arm[0] for *_, arm in matrix.micro_runs(["rust", "cross"])]
        self.assertEqual(builds, ["rust", "cross", "cross", "rust"] * 3)

    def test_resident_logs(self):
        header = "abc-def rw-s 00000000 00:12 3 /mnt/huge2m/test/publications/1.logbuffer\n"
        pages = "KernelPageSize:    2048 kB\nShared_Hugetlb:   2048 kB\nVmFlags: rd ht wr\n"
        self.assertTrue(matrix.logs(header + pages, True, 1))
        for bad in (pages.replace("2048 kB\nVm", "0 kB\nVm"), pages.replace("ht", "hg")):
            with self.assertRaises(ValueError):
                matrix.logs(header + bad, True, 1)
        with self.assertRaises(ValueError):
            matrix.logs(header + pages, False, 1)
        with self.assertRaises(ValueError):
            matrix.logs(header + pages, True, 2)
        normal = header.replace("/mnt/huge2m", "/dev/shm") + "KernelPageSize: 4 kB\nRss: 64 kB\n"
        self.assertTrue(matrix.logs(normal, False, 1))
        for bad in (normal.replace("4 kB", "2048 kB"), normal + "ShmemPmdMapped: 2048 kB\n"):
            with self.assertRaises(ValueError):
                matrix.logs(bad, False, 1)

    def test_link_flags(self):
        script = (HERE / "matrix.sh").read_text()
        self.assertNotIn("CMAKE_TOOLCHAIN_FILE", script)
        self.assertNotIn("-Cllvm-args", script)
        # Run the build loop with shell functions standing in for both compilers.
        stubs = """
lab=$PWD bin=$PWD here=$PWD res=$PWD llvm=22 CC=clang
cargo() { echo "$RUSTFLAGS $*"; }
clang() { echo "$*"; }
cp() { :; }
sha256sum() { :; }
"""
        with tempfile.TemporaryDirectory() as tmp:
            for kind, flags in (("normal", ""), ("cross", " -flto --target=x86_64-unknown-linux-gnu")):
                path = Path(tmp) / kind / "release/build/ergo-aeron-sys-test/out/build/aeron-driver/src/main/c/CMakeFiles/aeron_driver_static.dir"
                path.mkdir(parents=True)
                (path / "flags.make").write_text("C_FLAGS = -O3 -DNDEBUG" + flags + "\n")
            setup = script[script.index("cflags=("):script.index("\n{\n")]
            loop = script[script.index("for kind in"):script.index('sha256sum "$bin"')]
            result = subprocess.check_output(["/bin/bash", "-ec", stubs + setup + "\n" + loop],
                                             cwd=tmp, text=True)
            link = "-Wl,-mllvm,-inline-threshold=3000,-mllvm,-locally-hot-callsite-threshold=3000"
            commands = result.splitlines()
            self.assertEqual(len(commands), 7)
            for line in commands[:4]:
                self.assertNotIn("threshold", line)
            for line in commands[4:6]:
                self.assertIn(" -Clink-arg=" + link, line)
            self.assertIn(" " + link, commands[6])
            flags = (Path(tmp) / "flags.txt").read_text()
            self.assertEqual(flags.count(link), 3)
            self.assertNotIn("threshold", flags.replace(link, ""))

    def test_inlining(self):
        record = """--- !Passed
Pass:            inline
Name:            Inlined
Function:        _RNvNtCs_example
Args:
  - Callee:          aeron_buffer_claim_commit
  - Caller:          _RNvNtCs_example
...
"""
        self.assertTrue(matrix.inlines(record))
        for program in ("ipc", "calls"):
            self.assertNotIn("aeron_nano_clock", matrix.hot(program))
        with self.assertRaisesRegex(ValueError, "subscription_poll"):
            matrix.verify_inline("cross-ipc", record, "")
        good = "".join(record.replace("aeron_buffer_claim_commit", fn).replace(
            "_RNvNtCs_example", "_RNvNtCs_matrix_ipc4ping") for fn in matrix.hot("ipc"))
        matrix.verify_inline("cross-ipc", good, "0000 <_RNvNtCs_matrix_ipc4ping>:\n  10: ret")
        matrix.verify_inline("c-lto-ipc", good.replace("_RNvNtCs_matrix_ipc4ping", "exchange"),
                             "0000 <exchange>:\n  10: ret")
        calls = "".join(record.replace("aeron_buffer_claim_commit", fn).replace(
            "_RNvNtCs_example", "_RNvNtCs_matrix_calls4poll") for fn in matrix.hot("calls"))
        for fn in matrix.hot("calls"):
            with self.assertRaisesRegex(ValueError, fn):
                matrix.verify_inline("cross-calls", calls,
                    f"0000 <_RNvNtCs_matrix_calls4poll>:\n  10: jmp 101 <{fn}.llvm.123>")
        with self.assertRaisesRegex(ValueError, "subscription_poll"):
            matrix.verify_inline("cross-ipc", good,
                "0000 <_RNvNtCs_matrix_ipc4pong>:\n  10: call 101 <aeron_subscription_poll>")
        for bad in ("!Missed", "aeron_other_caller"):
            with self.assertRaises(ValueError):
                matrix.inlines(record.replace("!Passed", bad) if bad.startswith("!") else
                               record.replace("_RNvNtCs_example", bad))


if __name__ == "__main__":
    unittest.main()
