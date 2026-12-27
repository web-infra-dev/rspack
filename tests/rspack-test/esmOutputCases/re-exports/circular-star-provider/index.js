export * as ns from "./lib.cjs";
export { value } from "./left.js";

it("should find a star export after a circular named re-export", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(entry.ns.value).toBe(42);
  expect(entry.read()).toBe(entry.ns);
  expect(entry.other).toBe(7);
  expect(entry.value).toBe(8);
});
