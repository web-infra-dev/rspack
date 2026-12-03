const fs = require("fs");
const path = require("path");

it("should tree-shake unused exports and pure re-exports for bare import()", async () => {
  const ran = new Promise(resolve => {
    globalThis.__onSideEffectRan = resolve;
  });
  import(/* webpackChunkName: "side-effect-chunk" */ "./side-effect-module");
  await ran;
  expect(globalThis.__sideEffectWithUnusedExportsRan).toBe(true);

  const chunk = fs.readFileSync(
    path.join(__dirname, "side-effect-chunk.js"),
    "utf-8"
  );
  expect(chunk).not.toContain("UNUSED_EXPORT_MARKER");
  expect(chunk).not.toContain("UNUSED_FN_MARKER");
  expect(chunk).not.toContain("PURE_REEXPORT_MARKER");
});

it("should still evaluate top-level imports of sideEffects:false dynamic entry while shaking its unused exports", async () => {
  await import(/* webpackChunkName: "pure-entry-chunk" */ "./pure-pkg/entry");
  expect(globalThis.__pureEntryDepValue).toBe(42);

  const chunk = fs.readFileSync(
    path.join(__dirname, "pure-entry-chunk.js"),
    "utf-8"
  );
  expect(chunk).not.toContain("UNUSED_IN_PURE_ENTRY_MARKER");
  expect(chunk).not.toContain("UNUSED_DEP_MARKER");
});

it("should tree-shake unused exports when preloaded with bare import() and selectively imported", async () => {
  // Bare preload
  import(/* webpackChunkName: "preload-chunk" */ "./preload-target");
  // Selective import
  const { usedExport } = await import(
    /* webpackChunkName: "preload-chunk" */ "./preload-target"
  );
  expect(usedExport).toBe("USED_PRELOAD_EXPORT");

  const chunk = fs.readFileSync(
    path.join(__dirname, "preload-chunk.js"),
    "utf-8"
  );
  expect(chunk).toContain("USED_PRELOAD_EXPORT");
  expect(chunk).not.toContain("UNUSED_PRELOAD_EXPORT");
});
