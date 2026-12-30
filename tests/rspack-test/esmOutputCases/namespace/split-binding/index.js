export let value = 100;
export * as ns from "./lib.js";

it("should resolve live namespace getters across chunks", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  const fs = await import(/* webpackIgnore: true */ "node:fs");
  expect(mod.ns.promises).toBe(fs.promises);
  expect(mod.ns.F_OK).toBe(fs.constants.F_OK);
  const path = await import(/* webpackIgnore: true */ "node:path");
  expect(mod.ns.basename).toBe(path.basename);
  expect(mod.ns.readBasename()).toBe(path.basename);
  expect(mod.ns.value).toBe(42);
  mod.ns.increment();
  expect(mod.ns.value).toBe(43);
  expect(mod.value).toBe(100);
});
