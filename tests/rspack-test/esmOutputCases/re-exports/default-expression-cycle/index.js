import { early } from "./source.js";
export { value, default } from "./source.js";

it("should preserve the temporal dead zone of a default expression", async () => {
  expect(early).toEqual(["ReferenceError", undefined]);
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(mod.default).toBe(42);
  expect(mod.value).toBe(42);
  const alias = await import(/* webpackIgnore: true */ "./alias.mjs");
  expect(alias.initial).toBe(42);
});

it("should preserve the temporal dead zone when the value is inlined", async () => {
  const mod = await import(/* webpackIgnore: true */ "./inline.mjs");
  expect(mod.early).toBe("ReferenceError");
  expect(mod.default).toBe(42);
});

it("should preserve the temporal dead zone of a captured CommonJS property", async () => {
  const mod = await import(/* webpackIgnore: true */ "./property.mjs");
  expect(mod.early).toBe("ReferenceError");
  expect(mod.default).toBe(42);
  expect(mod.bar).toBe(42);
});

it("should preserve the temporal dead zone of a generated namespace", async () => {
  const mod = await import(/* webpackIgnore: true */ "./namespace.mjs");
  expect(mod.early).toBe("ReferenceError");
  expect(mod.default.count).toBe(0);
  mod.default.increment();
  expect(mod.default.count).toBe(1);
});
