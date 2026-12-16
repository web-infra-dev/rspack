"""Paired builds, subprocess per observation. Separate trace runs."""

import json
import os
import random
import re
import subprocess
import sys
import time
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent


def percentile(values, q):
    return sorted(values)[round(q * (len(values) - 1))]


def compare(rows):
    rng = random.Random(20261215)
    assert rows
    pairs = {}
    for row in rows:
        pair = pairs.setdefault(row["pair"], {})
        assert row["backend"] not in pair, "duplicate observation"
        pair[row["backend"]] = row
    backends = (
        ("text", "ast")
        if rows[0]["backend"] in ("text", "ast")
        else ("classic", "next")
    )
    assert all(set(p) == set(backends) for p in pairs.values())
    for key in ["ms", "maxRSS", "heapUsed", "clientGraph", "cli"]:
        if key not in rows[0]:
            continue
        x, y = [[p[name][key] for p in pairs.values()] for name in backends]
        assert len(x) == len(y) and x
        paired = [(b / a - 1) * 100 for a, b in zip(x, y)]
        intervals = [median(rng.choices(paired, k=len(paired))) for _ in range(10000)]
        print(
            key,
            json.dumps(
                {
                    "n": len(paired),
                    "median": [median(x), median(y)],
                    "p95": [percentile(x, 0.95), percentile(y, 0.95)],
                    "paired_pct": median(paired),
                    "ci95": [
                        percentile(intervals, 0.025),
                        percentile(intervals, 0.975),
                    ],
                }
            ),
        )


def trace(file):
    spans = {}
    for line in file.read_text().splitlines():
        row = json.loads(line)
        if row.get("target") != "rspack_ast":
            continue
        fields = row["fields"]
        if fields.get("message", "").startswith("fallback."):
            counter = spans.setdefault(fields["message"], {"calls": 0})
            counter["calls"] += 1
        if "time.busy" not in fields:
            continue
        stat = spans.setdefault(
            row["span"]["name"], {"calls": 0, "bytes": 0, "sum_ms": 0}
        )
        n, u = re.fullmatch(r"([0-9.]+)(.+)", fields["time.busy"]).groups()
        stat["sum_ms"] += (
            float(n) * {"ns": 1e-6, "µs": 0.001, "us": 0.001, "ms": 1, "s": 1000}[u]
        )
        stat["calls"] += 1
        stat["bytes"] += fields.get("bytes", 0)
    assert spans, "empty trace"
    print(json.dumps(spans, sort_keys=True, indent=2))
    return spans


def check_chain(spans, backend, mode):
    linked = backend == "ast"
    minimized = mode == "production"
    expected = {
        "module.parse": 513,
        "module.semantic": 513,
        "module.scan": 513,
        "module.freeze": 513 if linked else 0,
        "module.thaw": 513 if linked else 0,
        "scope.parse": 0 if linked else 513,
        "scope.semantic": 0 if linked else 513,
        "next.parse": int(minimized and not linked),
        "minify.parse": 0,
        "ast.link": int(linked),
        "ast.freeze": int(linked and minimized),
        "ast.minify": int(linked and minimized),
        "ast.print": int(linked and not minimized),
        "next.print": int(minimized),
    }
    for name, count in expected.items():
        actual = spans.get(name, {}).get("calls", 0)
        if actual != count:
            raise RuntimeError(
                f"{mode} {backend} {name}: expected {count}, got {actual}"
            )


def observe(backend, action, cache=None):
    env = dict(os.environ, RSPACK_AST_BENCH=backend)
    if cache:
        env["AST_BENCH_CACHE"] = str(cache)
    with TemporaryDirectory(prefix=f"{action}-{backend}-", dir=output) as target:
        start = time.monotonic()
        result = subprocess.check_output(
            [
                "node",
                "--disable-warning=MODULE_TYPELESS_PACKAGE_JSON",
                ROOT / "build.mjs",
                project,
                target,
                mode,
                action,
            ],
            text=True,
            env=env,
        )
        elapsed = time.monotonic() - start
        row = json.loads(result)
        if action == "hmr":
            updates = json.loads((Path(target) / mode / "hmr.json").read_text())
            assert len(updates) == 50 and all(u["updates"] for u in updates)
            row["updates"] = updates
            row["initial_ms"] = row["ms"]
            row["ms"] = median(u["ms"] for u in updates)
            row["maxRSS"] = max(u["maxRSS"] for u in updates)
            del row["heapUsed"]
    row["process_ms"] = elapsed * 1000
    if row["ms"] > row["process_ms"] + 1000:
        raise RuntimeError(f"Compiler time exceeds process time. Check sleep. {row}")
    return row


if __name__ == "__main__":
    if sys.argv[1] == "chain":
        _, _, directory, mode, count = sys.argv
        output = Path(directory).resolve()
        output.mkdir(parents=True, exist_ok=False)
        fixture = output / "src"
        cmd = ["node", ROOT / "chain.mjs", fixture]
        subprocess.run([*cmd, "generate"], check=True)
        rows = []
        for backend in ("text", "ast"):
            target = output / backend
            subprocess.run([*cmd, mode, backend, target, "trace"], check=True)
            check_chain(trace(target / "trace.jsonl"), backend, mode)
        with (output / "samples.jsonl").open("x") as log:
            for pair in range(int(count)):
                order = ("text", "ast") if pair % 2 == 0 else ("ast", "text")
                for backend in order:
                    with TemporaryDirectory(dir=output) as target:
                        raw = subprocess.check_output(
                            [*cmd, mode, backend, target], text=True
                        )
                    row = dict(json.loads(raw), pair=pair)
                    print(json.dumps(row), file=log, flush=True)
                    rows.append(row)
        compare(rows)
    elif sys.argv[1] == "trace":
        trace(Path(sys.argv[2]))
    elif sys.argv[1] == "summary":
        compare(
            [json.loads(line) for line in Path(sys.argv[2]).read_text().splitlines()]
        )
    else:
        project, output, mode, pairs, *args = sys.argv[1:]
        if args not in ([], ["warm"], ["hmr"]):
            raise SystemExit("Expected PROJECT OUT MODE PAIRS [warm|hmr]")
        action = args[0] if args else "cold"
        output = Path(output).resolve()
        output.mkdir(parents=True, exist_ok=True)
        rows = []
        caches = {}
        seeds = {}
        with (output / "samples.jsonl").open("x") as log:
            if action == "warm":
                for backend in ("classic", "next"):
                    cache = output / f"cache-{backend}"
                    cache.mkdir()
                    caches[backend] = cache
                    seed = observe(backend, "seed", cache)
                    seeds[backend] = seed
                    seed["cacheBytes"] = sum(
                        p.stat().st_size for p in cache.rglob("*") if p.is_file()
                    )
                    assert seed["cacheBytes"]
                    (output / f"seed-{backend}.json").write_text(json.dumps(seed))
            for i in range(int(pairs)):
                order = ["classic", "next"]
                if i % 2:
                    order.reverse()
                for backend in order:
                    row = observe(backend, action, caches.get(backend))
                    if seeds:
                        assert row["hash"] == seeds[backend]["hash"]
                    row["pair"] = i
                    print(json.dumps(row), file=log, flush=True)
                    rows.append(row)
        compare(rows)
        assert len({row["binding"] for row in rows}) == 1
        assert len({tuple(row["licenses"]) for row in rows}) == 1
        if action != "hmr":
            for backend in order:
                assert (
                    len({row["hash"] for row in rows if row["backend"] == backend}) == 1
                )
