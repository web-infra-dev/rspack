import * as local from "./lib.cjs";

export { value, default as object } from "./lib.cjs";
export { local as ns };

local.default.value = 100;

it("should forward CommonJS exports from the chunk containing the entry", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  const other = await import(/* webpackIgnore: true */ "./other.mjs");

  expect(mod.value).toBe(42);
  expect(mod.object.value).toBe(100);
  expect(mod.ns).toBe(local);
  expect(mod.ns.default).toBe(mod.object);
  expect(other.answer).toBe(43);
  expect(other.default.answer).toBe(43);
});
