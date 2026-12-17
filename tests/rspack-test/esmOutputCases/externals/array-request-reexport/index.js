import { ns } from "./lib.js";

export { ns, promises } from "./lib.js";
export const result = ns;

it("should reuse an external property binding across chunks", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  const fs = await import(/* webpackIgnore: true */ "node:fs");

  expect(mod.promises).toBe(fs.promises);
  expect(mod.ns).toBe(fs.promises);
  expect(mod.result).toBe(fs.promises);
});
