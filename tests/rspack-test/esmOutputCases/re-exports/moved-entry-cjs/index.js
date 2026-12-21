export { shared } from "./shared.js";
export { value } from "./lib.cjs";

it("should forward CommonJS exports from the chunk containing the entry", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  const other = await import(/* webpackIgnore: true */ "./other.mjs");

  expect(mod.shared).toBe(44);
  expect(mod.value).toBe(42);
  expect(other.answer).toBe(43);
  expect(other.default.answer).toBe(43);
});
