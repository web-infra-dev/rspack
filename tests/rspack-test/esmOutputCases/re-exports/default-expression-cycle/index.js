import { early } from "peer";

var value = 41;
export { value };
export default value + 1;
value++;

it("should preserve the temporal dead zone of a default expression", async () => {
  expect(early).toEqual(["ReferenceError", undefined]);
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(mod.default).toBe(42);
  expect(mod.value).toBe(42);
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
