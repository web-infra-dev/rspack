export { shared } from "./shared.js";
export { value, default as object } from "./lib.cjs";
export * as ns from "./lib.cjs";

it("should forward CommonJS exports from the chunk containing the entry", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  const other = await import(/* webpackIgnore: true */ "./other.mjs");

  expect(mod.shared).toBe(44);
  expect(mod.value).toBe(42);
  expect(mod.object.value).toBe(42);
  expect(mod.ns.default).toBe(mod.object);
  expect(other.answer).toBe(43);
  expect(other.default.answer).toBe(43);
});
