export { default as promises } from "fs-promises";
export * as ns from "fs-promises";

it("should re-export external property expressions through local bindings", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  const fs = await import(/* webpackIgnore: true */ "node:fs");
  expect(mod.promises).toBe(fs.promises);
  expect(mod.ns).toBe(fs.promises);
});
