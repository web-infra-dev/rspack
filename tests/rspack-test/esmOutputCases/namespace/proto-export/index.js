export * as ns from "./lib.js";

it("should expose __proto__ as an own namespace property", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(Object.hasOwn(mod.ns, "__proto__")).toBe(true);
  expect(mod.ns.__proto__).toBe(42);
});
