# JavaScript AST pipeline experiments

There are two independent Rspack experiments behind the Cargo feature
`rspack_binding_api/ast-bench`. The Arco comparison changes the text
minimizer only. The static ESM comparison changes the linker, renderer and
minimizer input together. Both use published SWC Next 0.11.0. The loader
fusion replay is still a standalone measurement.

## Reproduce the cold build comparison

Use Node 24, the repository Rust toolchain and a clean output directory.
Build the JS packages first. Run from the Rspack root with the ecosystem
benchmark's Arco Pro checkout in `PROJECT` and an absolute path in `OUT`.
The command below uses the macOS arm64 binding filename.

```sh
pnpm run build:js
(cd crates/node_binding && PATH="$PWD/node_modules/.bin:$PATH" node scripts/build.mjs --profile release -- --features=rspack_binding_api/ast-bench)
export NAPI_RS_NATIVE_LIBRARY_PATH="$PWD/crates/node_binding/rspack.darwin-arm64.node"
B="$PWD/scripts/bench/ast-pipeline"
mkdir -p "$OUT"
unset RSPACK_AST_CODEGEN
RSPACK_AST_BENCH=next node "$B/verify.mjs" "$OUT"
for arm in classic next; do
  RSPACK_AST_BENCH="$arm" node "$B/build.mjs" "$PROJECT" "$OUT/$arm" production trace
  python3 "$B/measure.py" trace "$OUT/$arm/production/trace.jsonl"
  node "$B/compare.mjs" "$OUT/$arm/production" emitted
done
python3 "$B/measure.py" "$PROJECT" "$OUT/cold" production 20
python3 "$B/measure.py" summary "$OUT/cold/samples.jsonl"
python3 "$B/measure.py" "$PROJECT" "$OUT/control" development 20
python3 "$B/measure.py" "$PROJECT" "$OUT/warm" production 20 warm
```

The standalone verification checks four outputs, their source maps, extracted
licenses and trace counts. It expects one Next success and three Classic paths
(private identifier, locally bound pure function, custom formatting).

Without the Cargo feature both switches have no effect. On the text path
`RSPACK_AST_BENCH=next` selects Next's default compressor and mangler.
The binding recognizes the usual two-pass Classic input shape and allows
ASCII-only output and dotted pure function names. The compression target
comes from the requested ECMA version. This does not downlevel input syntax.
Next uses its own pass schedule. A private identifier or a locally bound pure function root causes an
asset-level fallback. Other custom compression, mangling and formatting
options stay on Classic. Check `next.print`, `next.map`, `minify.parse`,
`fallback.private` and `fallback.bound_pure_func` before interpreting results. Parse and semantic diagnostics return control to Classic.
The experiment combines the printer map with the input map through
`SourceMapSource`, temporarily copying both texts. It does not implement
cross-module source origins. The two backends use distinct hash inputs.

Each observation uses a new process and a fresh output directory. Cold
runs disable caching. The optional `warm` argument seeds each backend's
persistent cache once and measures read-only starts. The harness records
the seed cache size, requires graph recovery and compares JS digests to the
seed. Production also requires a 100% minimizer cache hit.
Use a new output directory per batch. A compiler duration exceeding process
elapsed time by over one second aborts the run, which can catch system sleep
on macOS. Inspect the samples for other scheduling disruptions.
Timing covers compiler.run, excluding configuration, construction, close and
post-build inspection. ABBA reverses pair order every other pair. The report
uses paired relative changes and a percentile interval from 10,000 bootstrap
resamples of the median. RSS is the process high-water mark in KiB. heapUsed
is one V8 sample before close. Output digests are checked within each arm.
Sizes use gzip level 9 and Brotli quality 11 per JS file. Initial means the
union of entrypoint files. Stage spans measure cumulative busy time across
threads. Source spans count native conversions and update attempts. They
cannot see reads satisfied by a JavaScript cache. Classic exposes one combined
compress/mangle call. Traced builds are excluded from wall-time results.

## Static ESM from parser to emit

Use the release binding, `B` and `OUT` from above. No external project is needed.
Use fresh directories for each run.

```sh
node "$B/verify-chain.mjs" "$OUT"
python3 "$B/measure.py" chain "$OUT/esm-dev" development 20
python3 "$B/measure.py" chain "$OUT/esm-prod" production 20
```

To compile a compatible fixture directly, set `RSPACK_AST_CODEGEN=strict`
before creating the compiler. Use one closed static JavaScript ESM entry,
`devtool: false`, `cache: false`, `incremental: false`, classic IIFE output,
and `optimization: { concatenateModules: true, splitChunks: false, sideEffects: false }`.
Enable or disable `optimization.minimize` as appropriate. Strict selects Next
when minimizing. Unset the variable to restore the usual text linker.

The scanner freezes module syntax and saves binding/reference indices.
The linker uses Rspack's concatenation order and module graph, resolves
imports and re-exports, applies supported literal and pure-expression edits,
and copies supported statements into a strict IIFE. Without a minimizer it
prints the final IIFE immediately and releases the arena. With the built-in
minimizer it snapshots the linked tree and prints only on first text access.
The minimizer consumes the snapshot at optimize-size, rebuilding semantics
without parsing printed JS. Replacing
the asset with text makes that text the input. A pre-minify Source read
can cause an additional print. The verifier checks trace counts, emitted
behavior, cycles, TDZ, live bindings, asset replacement and error paths.

This internal switch is for controlled fixtures only. It bypasses custom
render hooks and supports a subset of plain JS with named/default imports,
simple declarations, functions and expressions. It does not support loaders,
JSX, arbitrary dependency templates, dynamic chunks, namespaces, HMR,
library exports, source maps or license extraction. The importer discards
original positions and ordinary comments. Use the normal build for plugins
and real projects. There is no automatic retry or persistent AST cache.

`RSPACK_AST_BUDGET_BYTES` defaults to 64 MiB per compiler. It charges retained
snapshots plus source length, including shared source bytes. It excludes
working arenas, binding tables and final output. Strict fails if this limit
is exceeded. It is not an RSS bound.

Each synthetic run generates 512 small functions in separate modules and
one entry. Both arms enable concatenation and use the same Next optimizer
in production. The harness verifies all 512 results outside the timer.
It reports separate traces and paired compiler.run timings, RSS and V8 heap.
Negative paired percentages mean lower values on the AST arm. These results
do not establish application-level speedups.

## Replay the three isolated experiments

The standalone Cargo project shares the in-process snapshot implementation
with the JavaScript plugin. It needs no sibling checkout or Cargo patch.
The decoder accepts only same-version, internally produced program bytes
with the exact original source. Keep captured sources outside the repo.

```sh
for mode in development production; do
  node "$B/build.mjs" "$PROJECT" "$OUT/corpus" "$mode" capture
done
cargo build --manifest-path "$B/Cargo.toml" --release --locked --features count-allocations
cp "$B/target/release/ast-pipeline" "$OUT/count"
cargo build --manifest-path "$B/Cargo.toml" --release --locked
cp "$B/target/release/ast-pipeline" "$OUT/time"
for mode in development production; do
  data="$OUT/corpus/$mode"
  for action in parse arena full symbols freeze; do "$OUT/count" "$data" "$action"; done
  for action in check transform-check reparse freeze split fused; do "$OUT/time" "$data" "$action"; done
done
data="$OUT/corpus/production"
node "$B/compare.mjs" "$data" classic
for action in minify direct restored; do "$OUT/time" "$data" "$action"; done
node "$B/compare.mjs" "$data" size
```

- `live` is additional requested Rust heap bytes after loading shared sources,
  measured only with count-allocations. It excludes the module graph and
  source text. `arena` drops the semantic owner after analysis, `full` keeps
  it, and `symbols` keeps reference node, symbol and flags only. The latter
  estimates the cost of one table, not a complete linker. An optional byte
  limit after `freeze` bounds the stored payload in sorted file order. It
  excludes container capacity and transient working memory. No eviction
  policy is installed in the compiler.
- `check` compares output before freeze and after releasing the original
  arenas. Stable row numbers also preserve detached nodes. `transform-check`
  verifies transformed snapshots. This is an in-process format only.
- `split` and `fused` process project JS/TS/JSX/TSX input with Next's TypeScript,
  automatic JSX and development Refresh transforms. Split also prints,
  reparses and analyzes JS. The transformer can internally reanalyze.
  This measures removable work without browserslist lowering, loader hooks,
  dependency scanning or source maps. It does not establish a build speedup.
- A uses Classic minifySync over N-API. B (`minify`) includes Next parse,
  validation, optimization and printing. C (`direct`) times optimization and
  printing on the same validated AST. `restored` adds thaw. C excludes the
  cost of creating a chunk tree and assumes semantic validation is available.
  Setup still runs outside the C timer. Replay verifies byte equality among
  all three Next paths and parses the outputs as scripts. Use the native
  paired comparison for an end-to-end result.

## Arco pro hot update smoke test

```sh
python3 "$B/measure.py" "$PROJECT" "$OUT/rebuild" development 20 hmr
RSPACK_AST_BENCH=classic node "$B/build.mjs" "$PROJECT" "$OUT/hmr-classic" development hmr
RSPACK_AST_BENCH=next node "$B/build.mjs" "$PROJECT" "$OUT/hmr-next" development hmr
```

The harness copies the fixture source and configuration to a temporary
directory, links the installed dependencies and enables HMR. It performs
50 compiler runs with explicit modified files, rotating a leaf, a shared
hook and a changed export. It requires a JavaScript hot update each time.
Each run records compiler wall time and process high-water RSS in
`development/hmr.json`. For paired runs the script copies
these observations to the JSONL file, summarizes each compiler by the median
of its 50 updates and removes the temporary fixture. Development does not
normally minimize. These runs
exercise rebuild behavior without measuring an AST frontend or browser
refresh latency.
