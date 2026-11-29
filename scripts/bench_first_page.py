# /// script
# requires-python = ">=3.12"
# dependencies = ["psutil>=5.9; sys_platform == 'win32'"]
# ///
import argparse
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
from create_sample import PAGES, create_pdf  # noqa: E402

FIRST_PAGE = "first_page_painted"
FIRST_FRAME = "first_frame_presented"
OPENED = "open_to_page_painted"
TIMEOUT_SECONDS = 60


def binary():
    name = "likoma.exe" if os.name == "nt" else "likoma"
    return ROOT / "target" / "release" / name


def machine():
    if sys.platform == "darwin":
        def sysctl(key):
            return subprocess.run(["sysctl", "-n", key], capture_output=True, text=True).stdout.strip()

        memory = int(sysctl("hw.memsize") or 0) // 2**30
        return f"{sysctl('machdep.cpu.brand_string')}, {memory} GB, macOS {platform.mac_ver()[0]}"
    return f"{platform.processor() or platform.machine()}, {platform.system()} {platform.release()}"


def documents(directory, extra):
    small = ROOT / "tests/fixtures/reading.pdf"
    generated = []
    for count in (500, 2000):
        path = directory / f"generated-{count}.pdf"
        if not path.exists():
            create_pdf(path, [PAGES[index % len(PAGES)] for index in range(count)])
        generated.append(path)
    return [small, *generated, *extra]


def page_count(path):
    result = subprocess.run([binary(), "--check", path], capture_output=True, text=True, check=True)
    fields = dict(part.split("=", 1) for part in result.stdout.split())
    return int(fields["pages"])


def launch(mode, path, home):
    environment = dict(os.environ, LIKOMA_BENCH=mode, HOME=str(home), APPDATA=str(home))
    arguments = [binary()]
    if mode == "first-page":
        arguments.append(path)
    elif mode == "open":
        environment["LIKOMA_BENCH_FILE"] = str(path)
    started = time.perf_counter()
    process = subprocess.Popen(arguments, stdout=subprocess.PIPE, text=True, env=environment)
    stages = {}
    wall = None
    peak = 0
    if os.name == "nt":
        import psutil

        watched = psutil.Process(process.pid)
    for line in process.stdout:
        name, _, value = line.strip().partition("_ms=")
        if value:
            stages.setdefault(name, float(value))
        if wall is None and (FIRST_PAGE in stages or (mode == "startup" and FIRST_FRAME in stages)):
            wall = (time.perf_counter() - started) * 1000
            if os.name == "nt":
                peak = watched.memory_info().peak_wset
    if os.name == "nt":
        status = process.wait(TIMEOUT_SECONDS)
    else:
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = status
        peak = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    if wall is None or status != 0:
        raise RuntimeError(f"{mode} {path.name if path else ''}: no report (exit status {status})")
    return stages, wall, peak


def measure(mode, path, runs):
    with tempfile.TemporaryDirectory() as home:
        launch(mode, path, Path(home))
        return [launch(mode, path, Path(home)) for _ in range(runs)]


def stage_medians(results):
    stages = [run[0] for run in results]
    names = sorted(set().union(*stages), key=lambda name: statistics.median(run.get(name, 0) for run in stages))
    return {name: statistics.median(run[name] for run in stages if name in run) for name in names}


def summary(values, unit, scale=1.0):
    values = [value / scale for value in values]
    return f"{statistics.median(values):.0f} {unit} ({min(values):.0f} to {max(values):.0f})"


def main():
    parser = argparse.ArgumentParser(description="Measure startup, launch to first painted page, opening into a running app, and peak memory.")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--work-dir", type=Path, default=Path(tempfile.gettempdir()) / "likoma-bench")
    parser.add_argument("pdf", nargs="*", type=Path, help="Extra PDFs to measure")
    args = parser.parse_args()
    if not binary().is_file():
        sys.exit("Build first: cargo build --release")
    args.work_dir.mkdir(parents=True, exist_ok=True)
    print(f"Machine: {machine()}")
    print(f"Binary: {binary()}, {args.runs} runs after one warm-up launch per case, each with an empty Recent list")
    print()
    results = measure("startup", None, args.runs)
    print("Startup with no document:")
    print()
    print("| First frame presented (in process) | Launch to report (wall clock) | Peak resident memory |")
    print("| --- | --- | --- |")
    print(
        f"| {summary([run[0][FIRST_FRAME] for run in results], 'ms')} | "
        f"{summary([run[1] for run in results], 'ms')} | {summary([run[2] for run in results], 'MB', 2**20)} |"
    )
    breakdown = [("startup", stage_medians(results))]
    print()
    print("| Document | Pages | Size | Launch with file: first page painted | Open in running app: request to page painted | Peak resident memory (launch with file) |")
    print("| --- | --- | --- | --- | --- | --- |")
    for path in documents(args.work_dir, args.pdf):
        cold = measure("first-page", path, args.runs)
        warm = measure("open", path, args.runs)
        size = path.stat().st_size / 2**20
        print(
            f"| {path.name} | {page_count(path)} | {size:.1f} MB | "
            f"{summary([run[0][FIRST_PAGE] for run in cold], 'ms')} | "
            f"{summary([run[0][OPENED] for run in warm], 'ms')} | "
            f"{summary([run[2] for run in cold], 'MB', 2**20)} |",
            flush=True,
        )
        breakdown.append((f"{path.name}, launch with file", stage_medians(cold)))
        breakdown.append((f"{path.name}, open in running app", stage_medians(warm)))
    print()
    print("Median milliseconds after launch at which each stage first happened:")
    print()
    for name, medians in breakdown:
        print(f"- {name}: " + ", ".join(f"{stage} {value:.0f}" for stage, value in medians.items()))


if __name__ == "__main__":
    main()
