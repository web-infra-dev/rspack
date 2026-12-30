import * as ns from "./a.cjs";

it("should share a CommonJS namespace between wrapped and hoisted consumers", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(entry.leftValue).toBe(1);
  expect(entry.rightValue).toBe(1);
  expect(entry.left).toBe(entry.right);
  expect(entry.left).toBe(ns);
});
