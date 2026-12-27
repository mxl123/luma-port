"""Release build microbenchmarks. Uses only synthetic images, loopback and a mock board."""
import argparse
import io
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASE_REVISION = "efbcc2fcbb5229420aaab10f5d8daa24a3fb97bf"
BENCHES = [
    "control::tests::pointer_benchmark",
    "integration::latency",
    "integration::feedback_latency",
    "receiver::tests::decode_benchmark",
    "ui::tests::preview_benchmark",
]


def prepare_base(root):
    """Instrument only the tests in a disposable export of the exact previous revision."""
    archive = subprocess.check_output(["git", "archive", "--format=zip", BASE_REVISION], cwd=ROOT)
    with zipfile.ZipFile(io.BytesIO(archive)) as zipped:
        zipped.extractall(root)
    firmware = "firmware/tapveo-xiao-esp32s3-v0.4.1.bin"
    shutil.copy2(ROOT / firmware, root / firmware)

    def fixture(file, name):
        # These are top-level functions without nested unindented braces.
        src = (ROOT / file).read_text(encoding="utf-8")
        start = src.index("fn " + name + "(")
        return src[start:src.index("\n}", start) + 2]

    def append(file, text):
        with (root / file).open("a", encoding="utf-8") as f:
            f.write("\n" + text + "\n")

    append("src/control/tests.rs", "#[test]\n#[ignore]\n" +
           fixture("src/control/tests.rs", "pointer_benchmark"))
    append("src/integration.rs",
           '#[tokio::test(flavor = "multi_thread", worker_threads = 2)]\n#[ignore]\nasync ' +
           fixture("src/integration.rs", "feedback_latency"))

    # Reuse the old desktop's fields, but provide a synthetic egui context.
    # Skip device scanning, settings I/O and both real listeners.
    ui = (root / "src/ui.rs").read_text(encoding="utf-8")
    fields = ui[ui.index("let hub = Hub::new(dir, prefs.size);"):ui.index("app.start_mcp();")]
    fields = fields.replace("cc.egui_ctx.clone()", "ctx.clone()").replace("Self {", "Desktop {")
    fields = fields.replace("            error,", "            error: None,")
    desktop = fixture("src/ui/tests.rs", "desktop")
    call = "Desktop::with_settings(&ctx, dir, prefs, None)"
    if call not in desktop:
        raise RuntimeError("The headless desktop fixture needs updating")
    append("src/ui.rs", "\n".join([
        "#[cfg(test)] mod tests {", "use super::*;",
        desktop.replace(call, fields + "app"), fixture("src/ui/tests.rs", "pass"),
        "#[test]\n#[ignore]", fixture("src/ui/tests.rs", "preview_benchmark"), "}",
    ]))


def build(root=ROOT):
    build_cmd = ["cargo", "test", "--locked", "--release", "--bin", "lumaport",
                 "--no-run", "--message-format=json-render-diagnostics"]
    if root != ROOT:
        # Identical versions of path dependencies can have different code.
        # Never let Cargo reuse their artifacts across the two checkouts.
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
        build_cmd.extend(["--target-dir", str(target / "benchmark-base")])
    artifacts = subprocess.check_output(build_cmd, cwd=root, encoding="utf-8")
    for line in artifacts.splitlines():
        artifact = json.loads(line)
        if (artifact.get("reason") == "compiler-artifact" and artifact.get("executable")
                and artifact["target"]["name"] == "lumaport" and artifact["profile"]["test"]):
            return Path(artifact["executable"])
    raise RuntimeError("Cargo did not produce the desktop test binary")


def parse(text):
    results = {}
    for line in text.splitlines():
        if "p50=" not in line or "p95=" not in line:
            continue
        if "hits=" in line:
            key = "tap_estimate" if "fast=true" in line else "tap_visual"
            if "hits=20/20," not in line:
                raise RuntimeError(f"Unexpected simulated pointer miss: {line}")
            n = 20
        elif "1080p IDR" in line:
            key, n = "decode_1080p", 100
        elif "desktop preview" in line:
            key, n = "preview_884x1920", 100
        else:
            header, count = line.rsplit("n=", 1)
            key = header.split("... ")[-1].strip().lower().replace(" ", "_")
            n = int(count.split()[0])
        metrics = re.findall(r"p(50|95)=([0-9.]+) (ms|µs)", line)
        if len(metrics) != 2 or key in results:
            raise RuntimeError(f"Unexpected report: {line}")
        results[key] = {"n": n}
        for percentile, value, unit in metrics:
            results[key][f"p{percentile}_ms"] = float(value) / (1000 if unit == "µs" else 1)
    if len(results) != 11 or f"{len(BENCHES)} passed; 0 failed" not in text:
        raise RuntimeError("Incomplete benchmark run\n" + text[-1200:])
    return results


def run(binary):
    # Allowlist test names. In particular, never select read_only_usb_status.
    cmd = [str(binary.resolve()), "--ignored", "--test-threads=1", "--nocapture", "--exact", *BENCHES]
    proc = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, encoding="utf-8", timeout=300)
    if proc.returncode:
        raise RuntimeError(proc.stdout[-1800:])
    return parse(proc.stdout)


def summary(rounds):
    return {
        op: {"samples": sum(r[op]["n"] for r in rounds),
             **{p: round(statistics.median(r[op][p] for r in rounds), 4)
                for p in ("p50_ms", "p95_ms")}}
        for op in rounds[0]
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--rounds", type=int, default=3)
    p.add_argument("--binary", type=Path, help="use an existing local release test executable")
    comparison = p.add_mutually_exclusive_group()
    comparison.add_argument("--compare", type=Path, help="test binary with the same five benchmarks")
    comparison.add_argument("--compare-base", action="store_true",
                            help="build the pinned previous revision from this Git clone")
    p.add_argument("--output", type=Path)
    opts = p.parse_args()
    if not 1 <= opts.rounds <= 100:
        p.error("expected 1-100 rounds")
    if opts.compare_base:
        with tempfile.TemporaryDirectory(prefix="lumaport-baseline-") as directory:
            root = Path(directory)
            prepare_base(root)
            baseline = build(root)
            measure(opts, baseline)
    else:
        measure(opts, opts.compare)


def measure(opts, baseline):
    binaries = [("candidate", opts.binary or build())]
    if baseline:
        binaries.insert(0, ("baseline", baseline))
    groups = {key: [] for key, _ in binaries}
    for i in range(opts.rounds):
        for key, binary in binaries:
            print(f"{i+1}/{opts.rounds} {key}", file=sys.stderr, flush=True)
            groups[key].append(run(binary))
        binaries.reverse()
    result = {"os": platform.system(), "arch": platform.machine(),
              "method": "simulated, median of per-round percentiles",
              "summary": {k: summary(v) for k, v in groups.items()}, "rounds": groups}
    if opts.compare_base:
        result["baseline_revision"] = BASE_REVISION
    text = json.dumps(result, ensure_ascii=False, indent=2)
    if opts.output:
        opts.output.write_text(text + "\n", encoding="utf-8")
    print(text)


if __name__ == "__main__":
    main()
