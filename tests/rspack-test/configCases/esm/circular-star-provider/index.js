export * as ns from "./lib.cjs";
export { value } from "./left.js";
export { x as renamed } from "./rename.js";
export * as copied from "./copied.js";
export { value as dynamicValue } from "./dynamic.js";
export { value as leftValue, other as leftOther } from "./asymmetric-left.js";
export { value as rightValue, other as rightOther } from "./asymmetric-right.js";

it("should find a star export after a circular named re-export", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(entry.ns.value).toBe(42);
  expect(entry.read()).toBe(entry.ns);
  expect(entry.other).toBe(7);
  expect(entry.value).toBe(8);
  expect(entry.dynamicValue).toBe(17);
});

it("should resolve each name through the side of the cycle that provides it", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  expect([entry.leftValue, entry.rightValue]).toEqual([8, 8]);
  expect([entry.leftOther, entry.rightOther]).toEqual([12, 12]);
});

it("should preserve renamed bindings and initialized CommonJS values", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(entry.renamed).toBe(1);
  expect(entry.copied.x).toBe(1);
});
