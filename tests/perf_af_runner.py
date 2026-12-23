"""Compare paired HTTP/3 trials using the unchanged Test 3 client and validator."""

import argparse
import contextlib
import csv
import datetime
import errno
import hashlib
import json
import math
import os
import platform
import signal
import statistics
import subprocess
import sys
import time
from pathlib import Path


CLIENT_COUNTS = (1, 8, 64)
PAIRS = 5
MAX_ATTEMPTS = 2
WARMUP = 5
DURATION = 20
BUILD_TOOLS = {"cargo", "cargo-clippy", "cargo-fmt", "pytest", "py.test", "rustc", "maturin"}
CGROUP_ROOT = Path("/sys/fs/cgroup")


def cpu_list(value):
    """Accept a comma-separated list of individual logical CPUs."""
    parts = value.split(",")
    if not all(part.isascii() and part.isdecimal() for part in parts):
        raise argparse.ArgumentTypeError("use individual CPU numbers separated by commas")
    cpus = tuple(int(part) for part in parts)
    if len(set(cpus)) != len(cpus):
        raise argparse.ArgumentTypeError("CPU numbers must be unique")
    return cpus


def flag_cpus(cpus):
    return ",".join(map(str, cpus))


def plan():
    """Alternate the first variant across pairs and rotate concurrency across rounds."""
    for pair in range(1, PAIRS + 1):
        order = ("baseline", "candidate") if pair % 2 else ("candidate", "baseline")
        offset = (pair - 1) % len(CLIENT_COUNTS)
        for clients in CLIENT_COUNTS[offset:] + CLIENT_COUNTS[:offset]:
            for variant in order:
                yield pair, clients, variant


def improvement(baseline, candidate, higher_is_better):
    """Return the candidate improvement relative to the baseline, in percent."""
    direction = 1 if higher_is_better else -1
    return direction * (candidate - baseline) * 100 / baseline


def score(rows, objective):
    """Summarize complete paired cells and apply the objective and guardrails."""
    metric = "cpu_us_per_request" if objective == "cpu" else "memory_bytes"
    minimum = 3 if objective == "cpu" else 5
    results = {}
    metrics = {"cpu_us_per_request": False, "memory_bytes": False, "rps": True, "p99_ms": False}
    indexed = {
        (row["clients"], row["pair"], row.get("attempt", 1), row["variant"]): row for row in rows
    }
    for clients in CLIENT_COUNTS:
        pairs = []
        selected_attempts = {}
        for pair in range(1, PAIRS + 1):
            for attempt in range(1, MAX_ATTEMPTS + 1):
                baseline = indexed.get((clients, pair, attempt, "baseline"))
                candidate = indexed.get((clients, pair, attempt, "candidate"))
                if baseline and candidate and baseline["valid"] and candidate["valid"]:
                    pairs.append((baseline, candidate))
                    selected_attempts[pair] = attempt
                    break
        cell = {"valid_pairs": len(pairs), "selected_attempts": selected_attempts,
                "metrics": {}, "verdict": "inconclusive"}
        for key, higher in metrics.items():
            before = [baseline[key] for baseline, _ in pairs]
            after = [candidate[key] for _, candidate in pairs]
            changes = [improvement(baseline, candidate, higher) for baseline, candidate in zip(before, after)]
            before_median = statistics.median(before) if pairs else None
            after_median = statistics.median(after) if pairs else None
            cell["metrics"][key] = {
                "baseline_median": before_median,
                "candidate_median": after_median,
                "paired_improvement_percent": changes,
                "median_improvement_percent": improvement(before_median, after_median, higher) if pairs else None,
                "improved_pairs": sum(change > 0 for change in changes),
                "regressed_pairs": sum(change < 0 for change in changes),
            }
        if len(pairs) == PAIRS:
            regressions = [
                key for key, values in cell["metrics"].items()
                if key != "cpu_us_per_request" and values["median_improvement_percent"] < -3
                and values["regressed_pairs"] >= 4
            ]
            values = cell["metrics"][metric]
            if regressions:
                cell["verdict"] = "regression"
            elif values["median_improvement_percent"] >= minimum and values["improved_pairs"] >= 4:
                cell["verdict"] = "improvement"
            else:
                cell["verdict"] = "unchanged"
            cell["regressions"] = regressions
        results[clients] = cell
    return results


def build_tool(pid):
    """Identify executing build/test tools without logging the process arguments."""
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
    except FileNotFoundError:
        return None
    args = os.fsdecode(raw).rstrip("\0").split("\0")
    executable = Path(args[0]).name
    if executable in BUILD_TOOLS:
        return executable
    if executable.startswith(("python", "pypy")):
        # Console scripts and `python -m pytest` run with a Python argv[0].
        options = iter(args[1:])
        for arg in options:
            if arg in ("-W", "-X", "--check-hash-based-pycs"):
                next(options, None)
            elif arg == "-m":
                module = next(options, "").split(".", 1)[0]
                return module if module in BUILD_TOOLS else None
            elif arg == "-c":
                return None
            elif not arg.startswith("-"):
                script = Path(arg).name
                return script if script in BUILD_TOOLS else None
    return None


def wait_for_idle(wait_seconds):
    """Wait for real build and test processes, filtering command-line mentions."""
    deadline = time.monotonic() + wait_seconds
    previous = []
    while True:
        scan = subprocess.run(["pgrep", "-af", "cargo|pytest|rustc|maturin"],
                              capture_output=True, text=True, errors="replace")
        if scan.returncode not in (0, 1):
            raise RuntimeError(f"pgrep failed with status {scan.returncode}")
        blockers = []
        for line in scan.stdout.splitlines():
            pid = line.partition(" ")[0]
            if pid.isdecimal() and (tool := build_tool(pid)):
                blockers.append((pid, tool))
        if not blockers:
            return
        if blockers != previous:
            print("Waiting for " + ", ".join(f"{tool} ({pid})" for pid, tool in blockers), flush=True)
            previous = blockers
        if time.monotonic() >= deadline:
            raise RuntimeError("other build or test processes did not finish before the wait deadline")
        time.sleep(2)


def pinned(cpus, command):
    return ["taskset", "-c", flag_cpus(cpus), "env", f"GOMAXPROCS={len(cpus)}", *command]


def wait_ready(server, port, cert):
    """Wait for the same verified HTTP/3 orders probe used by Test 3."""
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline and server.poll() is None:
        probe = subprocess.run(
            ["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "--max-time", "2", "--http3-only",
             "--cacert", cert, "--resolve", f"localhost:{port}:127.0.0.1", "-H",
             "Authorization: Bearer demo-blue", f"https://localhost:{port}/v1/orders"],
            capture_output=True, text=True, check=False,
        )
        if probe.returncode == 0 and probe.stdout == "200":
            return
        time.sleep(0.25)
    raise RuntimeError(f"server on port {port} failed its HTTP/3 readiness probe, see its server log")


def kill_group(process):
    for sig, timeout in ((signal.SIGTERM, 5), (signal.SIGKILL, 5)):
        try:
            os.killpg(process.pid, sig)
        except ProcessLookupError:
            process.wait(timeout=timeout)
            return
        try:
            process.wait(timeout=timeout)
            if sig == signal.SIGTERM:
                # A child can survive the process-group leader's exit.
                continue
            return
        except subprocess.TimeoutExpired:
            continue
    raise RuntimeError(f"process group {process.pid} did not stop")


@contextlib.contextmanager
def serve(launcher, cpus, port, cert, directory, cgroup):
    command = pinned(cpus, [launcher, str(port)])
    if cgroup:
        wait_for_empty_cgroup(cgroup)
        # Join before taskset or the launcher can fork a helper; then keep this PID.
        command = ["sh", "-ec", 'printf "%s\\n" "$$" > "$1"; shift; exec "$@"',
                   "perf-af-cgroup", cgroup / "cgroup.procs", *command]
    with (directory / "server.log").open("wb") as log:
        env = {**os.environ, "VECTOR_PERF_AF_PID_FILE": str(directory / "server.pid")}
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log,
                                   stderr=subprocess.STDOUT, start_new_session=True, env=env)
        try:
            wait_ready(process, port, cert)
            yield process
        finally:
            kill_group(process)
            if cgroup:
                wait_for_empty_cgroup(cgroup)


def cgroup_pids(cgroup):
    pids = set()
    for path in cgroup.rglob("cgroup.procs"):
        try:
            pids.update(path.read_text().split())
        except OSError as error:
            # A child can disappear or be a threaded cgroup whose PIDs are
            # already reported by its domain parent.
            if error.errno not in (errno.ENOENT, errno.EOPNOTSUPP):
                raise
    return pids


def cgroup_populated(cgroup):
    return dict(line.split() for line in (cgroup / "cgroup.events").read_text().splitlines())["populated"] == "1"


def wait_for_empty_cgroup(cgroup):
    """Drain helpers before another trial can charge their usage to its server."""
    deadline = time.monotonic() + 5
    while cgroup_populated(cgroup):
        if time.monotonic() >= deadline:
            raise RuntimeError(f"benchmark cgroup still contains processes: {cgroup}")
        time.sleep(0.05)


def load_server_pid(pidfile, launcher_pid, cgroup):
    """Use the payload PID when a container monitor launches the HTTP server."""
    try:
        pid = pidfile.read_text().strip()
    except FileNotFoundError:
        return str(launcher_pid)
    if not cgroup or not pid.isascii() or not pid.isdecimal() or pid not in cgroup_pids(cgroup):
        raise RuntimeError("server PID file must identify a process within the benchmark cgroup")
    return pid


def cgroup_pss(cgroup):
    pss_kb = 0
    for pid in cgroup_pids(cgroup):
        try:
            with Path(f"/proc/{pid}/smaps_rollup").open() as mappings:
                for line in mappings:
                    if line.startswith("Pss:"):
                        pss_kb += int(line.split()[1])
                        break
        except (FileNotFoundError, ProcessLookupError):
            continue
    return pss_kb


def cgroup_cpu(cgroup):
    return int(dict(line.split() for line in (cgroup / "cpu.stat").read_text().splitlines())["usage_usec"])


def sample_cgroup(cgroup, client, started, peak_file, directory):
    """Collect whole-cgroup peak memory and PSS while the unchanged client runs."""
    start_cpu = end_cpu = None
    peak_pss = 0
    start, end = WARMUP, WARMUP + DURATION
    with (directory / "cgroup.csv").open("w", newline="") as stream:
        samples = csv.writer(stream)
        samples.writerow(("elapsed_s", "pss_kb", "memory_current_bytes", "cpu_usage_usec_at_boundary"))
        while client.poll() is None:
            elapsed = time.monotonic() - started
            boundary_cpu = None
            if start_cpu is None and elapsed >= start:
                start_cpu = boundary_cpu = cgroup_cpu(cgroup)
            if end_cpu is None and elapsed >= end:
                end_cpu = boundary_cpu = cgroup_cpu(cgroup)
            pss_kb = cgroup_pss(cgroup)
            peak_pss = max(peak_pss, pss_kb)
            samples.writerow((f"{elapsed:.3f}", pss_kb, (cgroup / "memory.current").read_text().strip(), boundary_cpu))
            if elapsed > end + 15:
                raise RuntimeError("load client exceeded the time limit")
            # Sample the memory every half second and take CPU readings at the window edges.
            next_sample = elapsed + 0.5
            for boundary in (start, end):
                if elapsed < boundary < next_sample:
                    next_sample = boundary
            time.sleep(max(0, started + next_sample - time.monotonic()))
    peak_file.seek(0)
    return {
        "cgroup_peak_bytes": int(peak_file.read()),
        "cgroup_sampled_peak_pss_kb": peak_pss,
        "cgroup_cpu_us": end_cpu - start_cpu if start_cpu is not None and end_cpu is not None else None,
    }


def verify_controls(args, variant, port, directory, cpus):
    for proto in ("h3", "curl3"):
        command = [args.controls, "-proto", proto, "-addr", f"127.0.0.1:{port}", "-ca", args.cert,
                   "-errors", getattr(args, f"{variant}_errors"), *args.db_flag]
        with (directory / f"controls-{proto}.log").open("wb") as log:
            run = subprocess.run(pinned(cpus, command), stdout=log, stderr=subprocess.STDOUT, timeout=90)
        if run.returncode:
            raise RuntimeError(f"{variant} {proto} controls failed, see {directory.name}/controls-{proto}.log")


def trial(args, pair, clients, variant, port, directory, cpus, cgroup):
    memory = {}
    if cgroup and cgroup_pids(cgroup):
        raise RuntimeError(f"{variant} cgroup must be empty before each trial")
    with contextlib.ExitStack() as stack:
        if cgroup:
            peak_file = stack.enter_context((cgroup / "memory.peak").open("r+b", buffering=0))
            peak_file.write(b"0")  # The reset belongs to this open descriptor.
        server = stack.enter_context(serve(getattr(args, variant), cpus, port, args.cert, directory, cgroup))
        wait_for_idle(args.wait_seconds)
        pid = load_server_pid(directory / "server.pid", server.pid, cgroup)
        command = [args.client, "-proto", "h3", "-addr", f"127.0.0.1:{port}", "-ca", args.cert,
                   "-connections", str(clients), "-warmup", f"{WARMUP}s", "-duration", f"{DURATION}s",
                   "-server-pid", pid, *args.db_flag]
        raw = directory / "client.json"
        with raw.open("wb") as stdout, (directory / "client.err").open("wb") as stderr:
            started = time.monotonic()
            load = subprocess.Popen(pinned(args.client_cpus, command), stdout=stdout, stderr=stderr,
                                    start_new_session=True)
            try:
                if cgroup:
                    memory = sample_cgroup(cgroup, load, started, peak_file, directory)
                client_status = load.wait(timeout=WARMUP + DURATION + 15)
            finally:
                if load.poll() is None:
                    kill_group(load)
    # Reuse Test 3's saturation and client-return-code checks verbatim.
    result = subprocess.run(
        [sys.executable, "-B", args.harness / "summarize.py", "annotate", raw,
         str(pair), f"{variant}@{len(cpus)}", str(clients), str(client_status)],
        capture_output=True, text=True, check=False,
    )
    if result.returncode:
        (directory / "annotate.err").write_text(result.stderr, encoding="utf-8")
        raise RuntimeError("Test 3 could not annotate the client output")
    row = json.loads(result.stdout)
    row.update(memory, pair=pair, variant=variant, client_status=client_status)
    row["cpu_us_per_request"] = row.get("server_cpu_per_req_us")
    if cgroup:
        row["memory_bytes"] = row["cgroup_peak_bytes"]
        if row.get("ok", 0) > 0 and row["cgroup_cpu_us"] is not None:
            row["cgroup_cpu_us_per_request"] = row["cgroup_cpu_us"] / row["ok"]
            row["cpu_us_per_request"] = row["cgroup_cpu_us_per_request"]
    elif "server_peak_rss_kb" in row:
        row["memory_bytes"] = row["server_peak_rss_kb"] * 1024
    if (row.get("proto"), row.get("connections"), row.get("seconds"), row.get("errors")) != (
        "h3", clients, DURATION, 0,
    ) or type(row.get("ok")) is not int or row["ok"] <= 0:
        row["invalid_reasons"].append("expected HTTP/3, the configured window and connections, and verified responses")
    for field in ("rps", "p99_ms", "cpu_us_per_request", "memory_bytes"):
        value = row.get(field)
        if type(value) not in (int, float) or not math.isfinite(value) or value <= 0:
            row["invalid_reasons"].append(f"missing or invalid {field}")
    if cgroup and not (row["cgroup_sampled_peak_pss_kb"] > 0 and row.get("cgroup_cpu_us_per_request", 0) > 0):
        row["invalid_reasons"].append("missing whole-cgroup PSS or CPU sample")
    row["valid"] = not row["invalid_reasons"]
    return row


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", required=True, type=Path, help="Linux scratch root for the checkout and benchmarks")
    parser.add_argument("--harness", required=True, type=Path, help="read-only Test 3 directory with summarize.py")
    parser.add_argument("--client", required=True, type=Path, help="unchanged Test 3 load-client binary")
    parser.add_argument("--controls", required=True, type=Path, help="unchanged Test 3 controls binary")
    parser.add_argument("--cert", required=True, type=Path, help="Test 3 public certificate PEM")
    parser.add_argument("--out", required=True, type=Path, help="new results directory")
    parser.add_argument("--server-cpus", required=True, type=cpu_list, help="default CPU list for either server")
    parser.add_argument("--client-cpus", required=True, type=cpu_list, help="CPU list for the load client")
    for variant in ("baseline", "candidate"):
        parser.add_argument(f"--{variant}", required=True, type=Path,
                            help="executable launcher that accepts a port and execs the orders server; container "
                                 "launchers may write the server PID to VECTOR_PERF_AF_PID_FILE")
        parser.add_argument(f"--{variant}-cpus", type=cpu_list, help=f"override the CPU list for the {variant}")
        parser.add_argument(f"--{variant}-cgroup", type=Path,
                            help=f"empty, delegated cgroup v2 for the {variant} and its descendants")
        parser.add_argument(f"--{variant}-errors", choices=("empty", "json", "json-loose"), default="json",
                            help=f"Test 3 error-response format for the {variant}")
    parser.add_argument("--db", action="store_true", help="use the Test 3 database orders contract for both variants")
    parser.add_argument("--objective", choices=("cpu", "memory"), default="cpu")
    parser.add_argument("--start-port", default=18600, type=int)
    parser.add_argument("--wait-seconds", default=1800, type=int, help="maximum wait for other build and test jobs")
    return parser.parse_args(argv)


def physical_cores(cpus):
    return {
        Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list").read_text().strip()
        for cpu in cpus
    }


def configure(args):
    if platform.system() != "Linux":
        raise RuntimeError("run this benchmark in the Linux scratch workspace")
    root = args.workspace.expanduser().resolve()
    if root == Path(root.anchor) or not root.is_dir():
        raise RuntimeError("--workspace must be a dedicated scratch directory")
    if not Path.cwd().resolve().is_relative_to(root) or not Path(__file__).resolve().is_relative_to(root):
        raise RuntimeError("the current directory and runner checkout must be under --workspace")
    for name in ("baseline", "candidate", "client", "controls", "cert", "harness", "out"):
        path = getattr(args, name).expanduser().resolve()
        if not path.is_relative_to(root):
            raise RuntimeError(f"--{name} must be under --workspace")
        if name in ("baseline", "candidate", "client", "controls") and not (path.is_file() and os.access(path, os.X_OK)):
            raise RuntimeError(f"--{name} must point to an executable file")
        setattr(args, name, path)
    if not args.cert.is_file() or not (args.harness / "summarize.py").is_file():
        raise RuntimeError("the Test 3 certificate and summarize.py must be readable")
    max_servers = 2 + 2 * MAX_ATTEMPTS * PAIRS * len(CLIENT_COUNTS)
    if not 1024 <= args.start_port <= 65535 - (max_servers - 1):
        raise RuntimeError("--start-port must leave room for the full plan on unprivileged ports")
    if args.wait_seconds < 0:
        raise RuntimeError("--wait-seconds must be nonnegative")
    if bool(args.baseline_cgroup) != bool(args.candidate_cgroup):
        raise RuntimeError("supply both variant cgroups to compare whole-service metrics")
    args.db_flag = ["-db"] if args.db else []
    allowed = os.sched_getaffinity(0)
    benchmark_cpus = set(args.client_cpus)
    if not benchmark_cpus <= allowed or len(physical_cores(args.client_cpus)) != len(args.client_cpus):
        raise RuntimeError("choose available client CPUs from distinct physical cores")
    client_cores = physical_cores(args.client_cpus)
    for variant in ("baseline", "candidate"):
        attr = f"{variant}_cpus"
        cpus = getattr(args, attr) or args.server_cpus
        setattr(args, attr, cpus)
        if not set(cpus) <= allowed:
            raise RuntimeError(f"--{variant}-cpus contains a CPU outside the current affinity")
        cores = physical_cores(cpus)
        if len(cores) != len(cpus) or cores & client_cores:
            raise RuntimeError(f"choose {variant} physical cores distinct from each other and from the client")
        benchmark_cpus.update(cpus)
        attr = f"{variant}_cgroup"
        if cgroup := getattr(args, attr):
            cgroup = cgroup.expanduser().resolve()
            setattr(args, attr, cgroup)
            if not cgroup.is_relative_to(CGROUP_ROOT) or cgroup == CGROUP_ROOT:
                raise RuntimeError(f"--{variant}-cgroup must be a dedicated cgroup v2 under {CGROUP_ROOT}")
            if not os.access(cgroup / "memory.peak", os.R_OK | os.W_OK):
                raise RuntimeError(f"--{variant}-cgroup requires a writable memory.peak controller file")
            if not os.access(cgroup / "cgroup.procs", os.R_OK | os.W_OK) or cgroup_populated(cgroup):
                raise RuntimeError(f"--{variant}-cgroup must be empty and have a writable cgroup.procs")
    if args.baseline_cgroup:
        pair_cores = physical_cores(benchmark_cpus)
        sampling_cpus = {cpu for cpu in allowed if not (physical_cores((cpu,)) & pair_cores)}
        if not sampling_cpus:
            raise RuntimeError("whole-cgroup PSS sampling needs a physical core outside the benchmark affinity")
        return sampling_cpus
    return set()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def record_trial(args, pair, clients, variant, attempt, port):
    wait_for_idle(args.wait_seconds)
    directory = args.out / f"pair-{pair:02}-{clients:02}-{variant}-attempt-{attempt}"
    directory.mkdir()
    cpus = getattr(args, f"{variant}_cpus")
    cgroup = getattr(args, f"{variant}_cgroup")
    try:
        row = trial(args, pair, clients, variant, port, directory, cpus, cgroup)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
        reason = str(exc) if isinstance(exc, RuntimeError) else type(exc).__name__
        row = {"pair": pair, "clients": clients, "variant": variant,
               "valid": False, "invalid_reasons": [reason]}
    row["attempt"] = attempt
    row["port"] = port
    print(f"pair={pair} clients={clients} attempt={attempt} {variant}: "
          f"{'valid' if row['valid'] else ', '.join(row['invalid_reasons'])}", flush=True)
    return row


def run(args):
    sampling_cpus = configure(args)
    if sampling_cpus:
        os.sched_setaffinity(0, sampling_cpus)
    os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=False)
    write_json(args.out / "environment.json", {
        "started_utc": datetime.datetime.now(datetime.UTC).isoformat(),
        "platform": platform.platform(), "python": platform.python_version(),
        "db": args.db, "objective": args.objective, "pairs": PAIRS, "max_attempts": MAX_ATTEMPTS,
        "warmup_seconds": WARMUP, "duration_seconds": DURATION,
        "baseline_cpus": args.baseline_cpus, "candidate_cpus": args.candidate_cpus,
        "client_cpus": args.client_cpus, "sampling_cpus": sorted(sampling_cpus),
        "memory_scope": "cgroup-v2 peak" if args.baseline_cgroup else "Test 3 process tree peak RSS",
        "cpu_scope": "cgroup-v2 sampled window" if args.baseline_cgroup else "Test 3 process tree measured window",
        "artifacts_sha256": {
            name: sha256(path)
            for name, path in (("client", args.client), ("controls", args.controls), ("cert", args.cert),
                               ("annotate", args.harness / "summarize.py"), ("baseline", args.baseline),
                               ("candidate", args.candidate))
        },
    })
    port = args.start_port
    trials = list(plan())
    write_json(args.out / "plan.json", trials)
    wait_for_idle(args.wait_seconds)
    for variant in ("baseline", "candidate"):
        directory = args.out / f"controls-{variant}"
        directory.mkdir()
        cpus = getattr(args, f"{variant}_cpus")
        cgroup = getattr(args, f"{variant}_cgroup")
        with serve(getattr(args, variant), cpus, port, args.cert, directory, cgroup):
            verify_controls(args, variant, port, directory, args.client_cpus)
        port += 1

    rows = []
    with (args.out / "trials.jsonl").open("w", encoding="utf-8", buffering=1) as evidence:
        for planned_pair in zip(trials[::2], trials[1::2]):
            for attempt in range(1, MAX_ATTEMPTS + 1):
                complete = True
                for pair, clients, variant in planned_pair:
                    row = record_trial(args, pair, clients, variant, attempt, port)
                    evidence.write(json.dumps(row, sort_keys=True) + "\n")
                    rows.append(row)
                    complete = complete and row["valid"]
                    port += 1
                if complete:
                    break
    summary = score(rows, args.objective)
    write_json(args.out / "summary.json", summary)
    for clients, cell in summary.items():
        print(f"{clients} clients: {cell['valid_pairs']}/{PAIRS} valid pairs, {cell['verdict']}")
    print(f"Results: {args.out}")
    return 0


def main():
    def stop(_sig, _frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, stop)
    try:
        return run(parse_args())
    except KeyboardInterrupt:
        print("perf-af: interrupted", file=sys.stderr)
        return 130
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
        print(f"perf-af: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
