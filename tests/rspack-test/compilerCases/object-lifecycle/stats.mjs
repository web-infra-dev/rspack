import assert from "node:assert/strict";
import { rspack } from "@rspack/core";
import {
  closeCompiler,
  createGCTracker,
  forceGC,
  runCompiler,
} from "@rspack/test-tools/helper/lifecycle";

async function build(tracker) {
  const compiler = rspack({ mode: "development", entry: {}, cache: false });
  // Only the compiler's own hook keeps this cache alive after the build.
  const cache = {};
  compiler.hooks.done.tap("CacheStats", (stats) => {
    cache.stats = stats;
  });

  try {
    await runCompiler(compiler);
  } finally {
    await closeCompiler(compiler);
  }

  tracker.track(compiler, "compiler");
  tracker.track(cache.stats, "stats");
  return cache.stats;
}

export default async function run() {
  const tracker = createGCTracker();
  let stats = await build(tracker);
  await forceGC();
  const json = stats.toJson({ all: false, hash: true, logging: "verbose" });
  assert.ok(json.hash);
  assert.equal(json.hash, stats.hash);

  // A binding handle must also keep its compilation alive on its own.
  let inner = stats.compilation.__internal_getInner().getStats();
  stats = null;
  await forceGC(2);
  assert.equal(inner.getLogging(0).length, 0);

  inner = null;
  await tracker.waitForCollection("compiler");
  await tracker.waitForCollection("stats");
}
