"""Run one Linux node, checkpoint on the Mac and pool counts across nodes."""
import array
import collections
import contextlib
import gzip
import json
import os
import platform
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

LAB = Path("/srv/x86lab")
BIN = LAB / "bin"
RESULTS = LAB / "results"
ARMS = [(build, fs) for build in ("c", "c-lto", "rust", "cross") for fs in ("shm", "huge")]
# payload bytes, stream pairs, open-loop interval in ns
PROFILES = {"A": (32, 1, 10000), "B": (1024, 4, 2000)}
REPS, MICRO_REPS = 8, 6
WARM = 50000
MICRO_WARM, MICRO_N = 256, 4096
BATCH = 1024
# spin is NativeIdleStrategy::BusySpin
DRIVER = dict(AERON_THREADING_MODE="SHARED", AERON_SHARED_IDLE_STRATEGY="spin",
              AERON_DIR_DELETE_ON_SHUTDOWN="true", AERON_PRINT_CONFIGURATION="true",
              AERON_IPC_MTU_LENGTH="1408", AERON_FILE_PAGE_SIZE="2097152",
              AERON_TERM_BUFFER_SPARSE_FILE="false", AERON_TERM_BUFFER_LENGTH="16777216",
              AERON_IPC_TERM_BUFFER_LENGTH="16777216")


def count(profile, mode):
    return 20000000 if mode == "closed" else 10**10 // PROFILES[profile][2]


def schedule(reps):
    for rep in range(reps):
        for profile in PROFILES:
            for mode in ("closed", "open"):
                start = rep % len(ARMS)
                order = ARMS[start:] + ARMS[:start]
                # Pair adjacent runs and reverse their order on each repetition.
                order.insert(order.index(("rust", "shm")) + int(rep % 2 == 0), ("control", "shm"))
                for arm in order:
                    yield rep + 1, profile, mode, arm


def stats(counts):
    n = sum(counts.values())
    if n < 10000:
        raise ValueError("too few observations for p99.99")
    result = [n, min(counts)]
    ranks = [(n * q + 9999) // 10000 for q in (5000, 9900, 9990, 9999)]
    seen = 0
    for value in sorted(counts):
        seen += counts[value]
        while ranks and seen >= ranks[0]:
            result.append(value)
            ranks.pop(0)
    return result + [max(counts)]


def logs(smaps, huge, expected):
    """Require resident explicit huge pages on every log, not just a huge mount."""
    found = {}
    for entry in re.split(r"(?m)(?=^[0-9a-f]+-[0-9a-f]+ )", smaps):
        name = entry.partition("\n")[0].split()
        if not name or not name[-1].endswith(".logbuffer"):
            continue
        values = {k: int(v) for k, v in re.findall(r"(?m)^(\w+):\s+(\d+) kB", entry)}
        resident = values.get("Shared_Hugetlb", 0) + values.get("Private_Hugetlb", 0)
        ht = "ht" in entry.partition("VmFlags:")[2].split()
        if huge:
            ok = (ht and resident > 0 and values["KernelPageSize"] == 2048
                  and name[-1].startswith("/mnt/huge2m/"))
        else:
            ok = (not ht and resident == 0 and values["KernelPageSize"] == 4
                  and values["Rss"] > 0 and not values.get("ShmemPmdMapped", 0)
                  and name[-1].startswith("/dev/shm/"))
        if not ok:
            raise ValueError("unexpected log mapping: " + entry)
        found[name[-1]] = entry
    if len(found) != expected:
        raise ValueError(f"expected {expected} mapped logs, saw {list(found)}")
    return found


def inlines(remarks, c_peer=False):
    evidence = []
    for record in re.findall(r"(?ms)^--- !Passed\s*\n(.*?)^\.\.\.", remarks):
        if (re.search(r"(?m)^Name:\s+Inlined$", record)
                and re.search(r"- Callee:\s+['\"]?aeron_\w+", record)
                and (c_peer or re.search(r"- Caller:\s+['\"]?(?:_(?:R|ZN)|aeron_subscription_poll\b)", record))):
            evidence.append(record)
    if not evidence:
        raise ValueError("no successful Aeron inline in final link")
    return evidence


def hot(program):
    peer = ["exclusive_publication_offer"] if program == "ipc" else [
        "publication_offer", "publication_try_claim"]
    return ["aeron_" + name for name in peer + ["subscription_poll", "image_poll"]]


def verify_inline(binary, remarks, assembly):
    """Require positive final-link evidence and reject surviving calls, including tail calls."""
    program = binary.split("-")[-1]
    names = hot(program)
    callers = set()
    peer = False
    remaining = set()
    for line in assembly.splitlines():
        symbol = re.match(r"^[0-9a-f]+ <(.+)>:", line)
        if symbol:
            caller = symbol[1]
            peer = ("matrix_" + program in caller if binary.startswith("cross") else
                    caller.split(".")[0] in {"main", "exchange", "offer", "echo", "receive"})
            if peer:
                callers.add(caller)
        elif peer and re.search(r"\b(callq?|jmpq?)\s", line):
            for name in names:
                if re.search("<" + name + r"(?=[.@+>])", line):
                    remaining.add(name)
    passed = set()
    for record in inlines(remarks, binary == "c-lto-ipc"):
        callee = re.search(r"- Callee:\s+['\"]?(\w+)", record)
        caller = re.search(r"- Caller:\s+['\"]?([^'\"\s]+)", record)
        if not callee or not caller or callee[1] not in names:
            continue
        name = caller[1]
        if (("matrix_" + program in name and name.startswith(("_R", "_ZN")))
                or (binary == "c-lto-ipc" and name.split(".")[0] in
                    {"main", "exchange", "offer", "echo", "receive"})
                or (callee[1] == "aeron_image_poll" and name.startswith("aeron_subscription_poll"))):
            passed.add(callee[1])
    results = {fn: ("call" if fn in remaining else "inlined" if fn in passed else "no evidence")
               for fn in names}
    message = ", ".join(f"{fn} {status}" for fn, status in results.items())
    if not callers or any(status != "inlined" for status in results.values()):
        raise ValueError(f"{binary}: {message}, peer symbols {len(callers)}")
    return message


def inspect_links():
    failures = []
    for binary in ("c-ipc", "rust-ipc", "rust-calls"):
        names = hot(binary.split("-")[-1])
        symbols = subprocess.check_output(["nm", "--defined-only", BIN / binary], text=True)
        missing = set(names) - set(symbols.split())
        if missing:
            raise ValueError(f"{binary}: missing native archive functions {sorted(missing)}")
        print(binary, "(separate archive)", ", ".join(fn + " call" for fn in names))
    for binary in ("c-lto-ipc", "cross-ipc", "cross-calls"):
        remarks = (LAB / (binary + ".yaml")).read_text()
        assembly = subprocess.check_output(["objdump", "-d", "--no-show-raw-insn", BIN / binary], text=True)
        relevant = [r for r in remarks.split("--- !") if any(" " + fn + "\n" in r
                                                            for fn in hot(binary.split("-")[-1]))]
        (RESULTS / (binary + ".yaml")).write_text("".join("--- !" + r for r in relevant))
        try:
            print(binary, verify_inline(binary, remarks, assembly))
        except ValueError as error:
            print(error)
            failures.append(binary)
    if failures:
        raise ValueError(f"failed inline gates: {failures}")


def cpus(spec):
    result = set()
    for item in spec.strip().split(","):
        if item:
            ends = item.split("-")
            result.update(range(int(ends[0]), int(ends[-1]) + 1))
    return result


def isolation(isolated, tickless, siblings):
    wanted = set(range(2, 6))
    if not wanted <= cpus(isolated) & cpus(tickless):
        raise ValueError(f"need CPUs 2-5 isolated and tickless: {isolated=} {tickless=}")
    for cpu in wanted:
        if cpus(siblings[cpu]) != {cpu}:
            raise ValueError(f"CPU {cpu} must have a dedicated core: {siblings}")


def check_irqs(delta):
    # Device IRQs have numbers. LOC and other kernel counters have names.
    for cpu in ("cpu2", "cpu3", "cpu4"):
        for field, count in delta[cpu].items():
            if count > 0 and re.fullmatch(r"irq\.\d+", field):
                raise ValueError(f"{cpu} received {field} ({count} total)")


def check_ticks(delta, seconds):
    # Allow two boundary ticks and up to two local timer interrupts per second.
    for cpu in ("cpu2", "cpu3", "cpu4"):
        ticks = delta[cpu]["irq.LOC"]
        if not 0 <= ticks <= 2 + 2 * seconds:
            raise ValueError(f"{cpu} LOC {ticks} over {seconds:.3f}s, check isolation")


def cause(trace, due, ns):
    """Report temporal overlap, never infer a host stall from missing guest events."""
    hits = set()
    for line in trace.splitlines():
        event = re.search(r"\[00([2-5])\]\s+\S+\s+(\d+\.\d+): (\w+):", line)
        if not event:
            continue
        cpu, stamp, name = event.groups()
        noise = re.search(r"start (\d+\.\d+) duration (\d+) ns", line)
        start = round(float(noise[1] if noise else stamp) * 1e9)
        end = start + (int(noise[2]) if noise else 0)
        if end < due or start > due + ns:
            continue
        if cpu == "5":
            if name == "sample_threshold" and "interferences 0" in line:
                hits.add("host")
        elif name == "sched_switch":
            hits.add("preemption")
        elif name.endswith(("irq_noise", "nmi_noise", "_entry")):
            hits.add("interrupt")
    return next((item for item in ("preemption", "interrupt", "host") if item in hits), "unexplained")


def tracing(on, dest):
    command = ("echo 0 >tracing_on; echo >trace; echo 1 >tracing_on" if on else
               "echo 0 >tracing_on; cat trace; cat per_cpu/cpu{2..5}/stats")
    trace = subprocess.check_output(["sudo", "bash", "-ec", "cd /sys/kernel/tracing; " + command], text=True)
    if not on:
        (dest / "trace.txt").write_text(trace)
        losses = re.findall(r"(?m)^(?:overrun|commit overrun|dropped events):\s*(\d+)", trace)
        if "sched_switch:" not in trace or len(losses) != 12 or any(map(int, losses)):
            raise ValueError("missing or overrun scheduler trace")
    return trace


def ipc_series(raw, expected, trace):
    # NumPy runs only on the node. Avoid a Python loop over 20 million samples.
    import numpy as np
    if len(raw) != 16 * (expected + 1):
        raise ValueError("short IPC series")
    pairs = np.frombuffer(raw, dtype="<i8").reshape(-1, 2)
    start, elapsed = map(int, pairs[0])
    due, values = pairs[1:].T
    if elapsed <= 0 or values.min() < 0 or due.min() < start or (due + values).max() > start + elapsed:
        raise ValueError("invalid IPC timing")
    worst = []
    for index in np.argpartition(values, -16)[-16:]:
        when, ns = int(due[index]), int(values[index])
        worst.append(dict(index=int(index), due_ns=when, ns=ns, cause=cause(trace, when, ns)))
    worst.sort(key=lambda row: -row["ns"])
    # Bound the dense histogram even if one stall lasts seconds.
    cutoff = 1000000
    common = np.bincount(values[values < cutoff])
    counts = {int(i): int(common[i]) for i in np.flatnonzero(common)}
    tail, freq = np.unique(values[values >= cutoff], return_counts=True)
    counts.update(zip(tail.tolist(), freq.tolist()))
    return {"rtt": (counts, 1)}, dict(start_ns=start, elapsed_ns=elapsed, worst=worst)


def snapshot(processes):
    """Per-thread counters, plus per-CPU steal ticks and IRQ counts."""
    data = {}
    for role, proc in processes.items():
        for task in Path(f"/proc/{proc.pid}/task").iterdir():
            status = (task / "status").read_text()
            fields = (task / "stat").read_text().rsplit(")", 1)[1].split()
            key = f"{role}.{task.name}"
            data[key] = dict(name=(task / "comm").read_text().strip(),
                             cpus=sorted(os.sched_getaffinity(int(task.name))),
                             minflt=int(fields[7]), majflt=int(fields[9]),
                             involuntary=int(re.search(r"nonvoluntary_ctxt_switches:\s+(\d+)", status)[1]))
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith(("cpu2 ", "cpu3 ", "cpu4 ")):
            data[line.split()[0]] = dict(steal_ticks=int(line.split()[8]))
    irq = Path("/proc/interrupts").read_text().splitlines()
    for cpu in ("cpu2", "cpu3", "cpu4"):
        column = irq[0].split().index(cpu.upper())
        for line in irq[1:]:
            number, _, counts = line.partition(":")
            values = counts.split()
            if len(values) > column and values[column].isdigit():
                data[cpu]["irq." + number.strip()] = int(values[column])
    return data


def counter_delta(before, after):
    return {k: {field: value - before[k].get(field, 0) for field, value in row.items()
                if isinstance(value, int) and (field in before[k] or field.startswith("irq."))}
            for k, row in after.items() if k in before}


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def check_stage(proc, wanted):
    line = proc.stdout.readline().decode().strip()
    if line != wanted:
        raise RuntimeError(f"{proc.args}: expected {wanted}, got {line!r}")
    return line


def resume(proc):
    proc.stdin.write(b"\n")
    proc.stdin.flush()


@contextlib.contextmanager
def process(command, cpu, directory, stderr, driver=False):
    with stderr.open("wb") as log:
        proc = subprocess.Popen(["taskset", "-c", cpu, *map(str, command)],
                                env=dict(os.environ, **DRIVER, AERON_DIR=str(directory)),
                                stdin=subprocess.PIPE, stdout=log if driver else subprocess.PIPE, stderr=log)
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            if proc.returncode and sys.exc_info()[0] is None:
                raise RuntimeError(f"{command} exit {proc.returncode}, see {stderr}")


def execute(dest, build, fs, profile=None, mode=None):
    micro = profile is None
    directory = Path("/mnt/huge2m" if fs == "huge" else "/dev/shm") / dest.name
    dest.mkdir()
    if micro:
        commands = {"calls": [BIN / f"{build}-calls", MICRO_WARM, MICRO_N + 1]}
        expected = 1
    else:
        size, streams, gap = PROFILES[profile]
        commands = {role: [BIN / f"{build}-ipc", role, streams, size,
                           gap if mode == "open" else 0, WARM, count(profile, mode)] for role in ("pong", "ping")}
        expected = streams * 2
    leader = "calls" if micro else "ping"
    with contextlib.ExitStack() as stack:
        driver = stack.enter_context(process([BIN / "media_driver"], "4", directory, dest / "driver.log", True))
        while not (directory / "cnc.dat").exists():
            if driver.poll() is not None:
                raise RuntimeError("driver died at startup")
            time.sleep(0.01)
        clients = {role: stack.enter_context(process(cmd, "0,1", directory, dest / (role + ".log")))
                   for role, cmd in commands.items()}
        all_procs = dict(clients, driver=driver)
        ready = {}
        for role, p in clients.items():
            ready[role] = check_stage(p, "ready NDEBUG" if build in ("c", "c-lto") else "ready debug_assertions=false")
            os.sched_setaffinity(p.pid, {3 if role == "pong" else 2})
        write_json(dest / "command.json", dict(commands={k: p.args for k, p in all_procs.items()}, ready=ready))
        for p in clients.values():
            resume(p)
        main = clients[leader]
        check_stage(main, "warm")
        proof = {role: logs(Path(f"/proc/{p.pid}/smaps").read_text(), fs == "huge", expected)
                 for role, p in clients.items()}
        write_json(dest / "logs.json", proof)
        before = snapshot(all_procs)
        for key, data in before.items():
            if key.startswith("driver.") and data["cpus"] != [4]:
                raise ValueError(f"driver moved: {data}")
        for role, proc in clients.items():
            wanted = [3 if role == "pong" else 2]
            if before[f"{role}.{proc.pid}"]["cpus"] != wanted:
                raise ValueError(f"{role} must run on {wanted}")
        tracing(True, dest)
        try:
            start = time.monotonic_ns()
            resume(main)
            check_stage(main, "done")
            end = time.monotonic_ns()
        finally:
            trace = tracing(False, dest)
        after = snapshot(all_procs)
        changes = counter_delta(before, after)
        write_json(dest / "counters.json", dict(start_ns=start, end_ns=end, delta=changes,
                                                before=before, after=after))
        check_irqs(changes)
        check_ticks(changes, (end - start) / 1e9)
        for p in clients.values():
            if p != main:
                check_stage(p, "done")
            resume(p)
        raw = main.stdout.read()
        for p in clients.values():
            if p.wait():
                raise RuntimeError(f"{p.args} failed")
        if driver.poll() is not None:
            raise RuntimeError("driver exited during measurement")
    if not micro:
        return ipc_series(raw, count(profile, mode), trace)
    values = array.array("q", raw)
    if len(values) != 4 * (MICRO_N + 1) or min(values) < 0:
        raise ValueError("short or invalid sample series")
    # Discard one complete round after the mapping inspection for every peer.
    values = values[4:]
    # Preserve paired differences, including negative estimates from noisy batches.
    with gzip.open(dest / "batches.csv.gz", "wt", compresslevel=1) as out:
        print("offer,claim,poll,poll_with_four_reads", file=out)
        for row in zip(*(values[i::4] for i in range(4))):
            print(*row, sep=",", file=out)
    series = {"offer": (values[0::4], BATCH), "try_claim+commit": (values[1::4], BATCH),
            "poll/fragment": (values[2::4], BATCH),
            "header/read": ([a-b for a, b in zip(values[3::4], values[2::4])], BATCH * 4)}
    return {op: (collections.Counter(data), div) for op, (data, div) in series.items()}, {}


def checkpoint(root, files):
    """Send a complete batch on the reserved SSH descriptors and wait for local storage."""
    if not os.environ.get("LAB_STREAM"):
        return
    with os.fdopen(3, "wb", closefd=False) as stream:
        for path in files:
            data = gzip.compress(path.read_bytes(), compresslevel=1)
            stream.write(f"{len(data)} {path.relative_to(RESULTS)}\n".encode())
            stream.write(data)
        stream.write(b"saved\n")
    if os.read(4, 1) != b"+":
        raise IOError(f"Mac did not acknowledge {root}")


def receive(root, command):
    """Commit run.json last. Pooling ignores any transfer cut short before it."""
    root.mkdir(parents=True, exist_ok=False)
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        try:
            for line in proc.stdout:
                if line == b"saved\n":
                    proc.stdin.write(b"+")
                    proc.stdin.flush()
                    continue
                length, name = line.decode().strip().split(" ", 1)
                if not re.fullmatch(r"[\w./+-]+", name) or ".." in Path(name).parts or Path(name).is_absolute():
                    raise ValueError(f"invalid result name {name}")
                payload = proc.stdout.read(int(length))
                if len(payload) != int(length):
                    raise IOError(f"interrupted transfer of {name}")
                data = gzip.decompress(payload)
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                partial = path.with_name(path.name + ".partial")
                with partial.open("xb") as out:
                    out.write(data)
                partial.rename(path)
            if proc.wait():
                raise RuntimeError(f"node failed, saved runs in {root}")
        finally:
            if proc.poll() is None:
                proc.terminate()
            for folder in (root, root / "internal"):
                if (folder / "info.txt").exists():
                    table(folder)


def save_attempt(dest, marker, meta):
    marker = dest / marker
    write_json(marker, meta)
    if os.environ.get("LAB_STREAM"):
        notice = subprocess.check_output([LAB / "harness/vm.sh", "notice"], text=True)
        (dest / "spot_notice").write_text(notice + "\n")
    checkpoint(dest, sorted(p for p in dest.iterdir() if p != marker) + [marker])


def measure(dest, build, fs, profile, mode):
    print(dest, flush=True)
    signal.alarm(120)
    try:
        series, meta = execute(dest, "rust" if build == "control" else build, fs, profile, mode)
    finally:
        signal.alarm(0)
    for op, (counts, divisor) in series.items():
        if op == "rtt":
            check_samples(counts)
        with gzip.open(dest / f"{op.replace('/', '-')}.csv.gz", "wt", compresslevel=1) as out:
            print(f"ns_divide_by_{divisor},count", file=out)
            for value in sorted(counts):
                print(value, counts[value], sep=",", file=out)
    return dict(meta, operations=list(series))


def collect(root, runs, info):
    if (root / "revision").exists():
        info += "\n\nComparison revision " + (root / "revision").read_text().strip()
    (root / "info.txt").write_text(info + "\n")
    checkpoint(root, sorted(p for p in root.iterdir() if p.is_file()))
    failures = 0
    incomplete = None
    try:
        for rep, profile, mode, (build, fs) in runs:
            label = f"{profile or 'micro'}-{mode or 'batch'}-{build}-{fs}"
            for suffix in ("", "-retry"):
                dest = root / f"{label}-{rep}{suffix}"
                try:
                    meta = measure(dest, build, fs, profile, mode)
                except (ValueError, RuntimeError, TimeoutError, subprocess.CalledProcessError) as error:
                    save_attempt(dest, "invalid.json", dict(label=label, rep=rep, error=str(error)))
                    failures += 1
                    if failures == 3:
                        raise
                    if suffix:
                        incomplete = f"{dest.name} failed: {error}"
                else:
                    save_attempt(dest, "run.json", dict(meta, label=label, rep=rep))
                    break
        if incomplete:
            raise ValueError(incomplete)
    finally:
        table(root)


def check_samples(counts):
    if sum(counts.values()) < 1000000:
        raise ValueError("p99.99 requires at least 100 observations in the upper 0.01% per run")


def saved(root):
    for marker in sorted(root.glob("*/run.json")):
        meta = json.loads(marker.read_text())
        for op in meta["operations"]:
            counts = collections.Counter()
            with gzip.open(marker.parent / f"{op.replace('/', '-')}.csv.gz", "rt") as hist:
                divisor = int(next(hist).split(",")[0].split("_")[-1])
                for line in hist:
                    value, n = map(int, line.split(","))
                    counts[value] += n
            if op == "rtt":
                check_samples(counts)
                if meta["worst"][0]["ns"] != max(counts):
                    raise ValueError(f"peak mismatch {marker}")
            yield meta, marker.parent.name, op, counts, divisor


def report(roots, out):
    def emit(*args):
        print(*args, file=out)

    rows = collections.defaultdict(list)
    for root in roots:
        host = (root / "info.txt").read_text().strip()
        emit(host, "\n")
        errors = {p.parent.name: json.loads(p.read_text())["error"].replace("|", "\\|").replace("\n", " ")
                  for p in sorted(root.glob("*/invalid.json"))}
        if errors:
            emit("|run|first attempt (excluded)|retry|\n|---|---|---|")
            for name, reason in errors.items():
                if name.endswith("-retry"):
                    continue
                retry = root / (name + "-retry")
                outcome = "retry passed" if (retry / "run.json").exists() else "no saved retry"
                if retry.name in errors:
                    outcome = "retry invalid, " + errors[retry.name]
                emit(f"|{name}|invalid, {reason}|{outcome}|")
            emit()
        for meta, name, op, counts, divisor in saved(root):
            rows[meta["label"], op].append((meta, f"{host.split(',')[0]}/{name}", counts, divisor))
    rtt = [key for key in rows if key[1] == "rtt"]
    if rtt:
        emit("RTT in ns. A uses 32 bytes on one stream pair at 100,000/s open. "
             "B uses 1,024 bytes on four pairs at 500,000/s open. Open RTT includes lateness.")
        emit("Closed mean uses peer elapsed time per echo. The c7a clock steps by about 10 ns. "
             "Seconds sum the measured intervals. Max labels show overlapping events on a shared host.")
        emit("Each peer warms up for 50,000 echoes and repeats 1,000 after mapping checks. "
             "See each run's run.json for the monotonic start and the 16 worst due times in ns.")
        emit("Control and rust-shm run the same rust-ipc binary. Compare their paired p50 gaps below.\n")
        emit("|arm|runs|n|min|p50|p99|p99.9|p99.99|max (shared host)|max run [index] and overlap|"
             "run p50 range|seconds|closed mean|")
        emit("|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---:|")
        controls = collections.defaultdict(dict)
        for key in sorted(rtt):
            label = key[0]
            pooled = collections.Counter()
            medians = []
            elapsed = 0
            for meta, run, counts, _ in rows[key]:
                pooled.update(counts)
                medians.append(stats(counts)[2])
                elapsed += meta["elapsed_ns"]
                if label.endswith(("-rust-shm", "-control-shm")):
                    cell, build, _ = label.rsplit("-", 2)
                    controls[cell, run.split("/")[0], meta["rep"]][build] = (
                        medians[-1], meta["elapsed_ns"] / sum(counts.values()))
            peak, run = max(((m["worst"][0], run) for m, run, *_ in rows[key]), key=lambda x: x[0]["ns"])
            summary = stats(pooled)
            mean = f"{elapsed/summary[0]:.2f}" if "-closed-" in label else "-"
            emit("|" + "|".join(map(str, [label, len(medians), *summary,
                f"{run} [{peak['index']}] {peak['cause']}", f"{min(medians)}–{max(medians)}",
                f"{elapsed/1e9:.3f}", mean])) + "|")
        gaps = collections.defaultdict(list)
        for (cell, _, _), pair in controls.items():
            if len(pair) == 2:
                gaps[cell].append(tuple(abs(a-b) for a, b in zip(pair["rust"], pair["control"])))
        for cell, values in sorted(gaps.items()):
            for metric, sample in zip(["p50", "elapsed mean"] if cell.endswith("closed") else ["p50"],
                                      zip(*values)):
                emit(f"\n{cell} noise floor, {len(sample)} absolute paired {metric} gaps, "
                     f"mean {sum(sample)/len(sample):.2f} ns, range {min(sample):.2f}–{max(sample):.2f} ns.")
    calls = [key for key in rows if key[1] != "rtt"]
    if calls:
        emit("\nMean ns per call from batches of 1,024. Header cost divides the paired time difference by four.\n")
        emit("|arm|operation|runs|mean|min run mean|max run mean|")
        emit("|---|---|---:|---:|---:|---:|")
        for key in sorted(calls):
            means = [sum(t * n for t, n in counts.items()) / sum(counts.values()) / divisor
                     for _, _, counts, divisor in rows[key]]
            emit(f"|{key[0]}|{key[1]}|{len(means)}|{sum(means)/len(means):.4f}|{min(means):.4f}|{max(means):.4f}|")


def table(root):
    with (root / "table.md").open("w") as out:
        report([root], out)


def pool(roots):
    available = []
    incomplete = False
    for root in roots:
        print(f"\n## {root}\n")
        if not (root / "info.txt").exists():
            print("INCOMPLETE. No results received.")
            incomplete = True
            continue
        expected = len(list(schedule(REPS))) + 2 * MICRO_REPS
        received = len(list(root.glob("*/run.json")))
        if received != expected:
            print(f"INCOMPLETE. Saved {received} of {expected} runs.\n")
            incomplete = True
        report([root], sys.stdout)
        available.append(root)
    for filename in ("revisions.txt", "Cargo.lock", "flags.txt"):
        if len(available) > 1 and not incomplete:
            inputs = {(root / filename).read_bytes() for root in available}
            if len(inputs) != 1:
                raise ValueError(f"hosts differ in {filename}, cannot pool")
    if available:
        print("\n## Pooled" + (" (incomplete)" if incomplete else "") + "\n")
        report(available, sys.stdout)
    if incomplete:
        raise ValueError("incomplete matrix, see saved tables")


def micro_runs(builds):
    for i in range(MICRO_REPS):
        for build in builds[::1 if i % 2 == 0 else -1]:
            yield i + 1, None, None, (build, "shm")


def check_isolation():
    path = Path("/sys/devices/system/cpu")
    isolated = (path / "isolated").read_text().strip()
    tickless = (path / "nohz_full").read_text().strip()
    siblings = {i: (path / f"cpu{i}/topology/thread_siblings_list").read_text().strip() for i in range(2, 6)}
    isolation(isolated, tickless, siblings)
    return f"isolated {isolated}, nohz_full {tickless}, siblings {siblings}"


def summary():
    gov = {}
    for cpu in (2, 3, 4):
        path = Path(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor")
        gov[cpu] = path.read_text().strip() if path.exists() else "unavailable"
    cpu = re.search(r"model name\s+: (.*)", Path("/proc/cpuinfo").read_text())[1]
    git = (RESULTS / "revisions.txt").read_text().splitlines()
    clock = Path("/sys/devices/system/clocksource/clocksource0/current_clocksource").read_text().strip()
    info = [platform.node(), platform.release(), cpu, f"governors {gov}", f"clocksource {clock}",
            f"ergo-aeron {git[0]}, Aeron {git[1]}" + (" (working tree changes)" if git[2:] else ""),
            check_isolation(),
            Path("/proc/cmdline").read_text().strip(),
            subprocess.check_output(["uptime"], text=True).strip(),
            subprocess.check_output(["taskset", "-c", "2", BIN / "c-ipc", "--clock"], text=True).strip()]
    text = ", ".join(info)
    for name in ("flags.txt", "inlining.txt"):
        text += "\n\n~~~\n" + (RESULTS / name).read_text() + "~~~"
    return text


def timeout(_signum, _frame):
    raise TimeoutError("peer or driver timed out")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--receive"]:
        receive(Path(sys.argv[2]), sys.argv[3:])
    elif sys.argv[1:2] == ["--pool"] and len(sys.argv) > 2:
        pool(list(map(Path, sys.argv[2:])))
    elif sys.argv[1:] == ["--inlines"]:
        inspect_links()
    elif sys.argv[1:] == ["--isolation"]:
        print(check_isolation())
    elif sys.argv[1:] == ["--dry-run"]:
        for rep, profile, mode, (build, fs) in schedule(REPS):
            size, streams, gap = PROFILES[profile]
            print(rep, profile, mode, fs, "control=rust-ipc" if build == "control" else f"{build}-ipc", "ping/pong", streams, size,
                  gap if mode == "open" else 0, WARM, count(profile, mode))
        for rep, _, _, (build, fs) in micro_runs(["rust", "cross"]):
            print(rep, fs, f"{build}-calls", MICRO_WARM, MICRO_N + 1, "(discard first round)")
    elif len(sys.argv) == 1:
        signal.signal(signal.SIGALRM, timeout)
        info = summary()
        write_json(RESULTS / "settings.json", dict(driver=DRIVER, profiles=PROFILES, host=info,
                   warmup=WARM, count={p: [count(p, m) for m in ("closed", "open")] for p in PROFILES}, steal_hz=os.sysconf("SC_CLK_TCK")))
        collect(RESULTS, [*schedule(REPS), *micro_runs(["rust", "cross"])], info)
    else:
        raise SystemExit("usage: matrix.py [--dry-run | --pool DIR... | --inlines | --isolation]")
