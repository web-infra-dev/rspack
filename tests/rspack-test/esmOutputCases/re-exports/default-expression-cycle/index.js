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

it("should initialize computed defaults after their cyclic importers run", async () => {
  async function load(name) {
    const mod = await import(/* webpackIgnore: true */ `./${name}.mjs`);
    expect(mod.early).toBe("ReferenceError");
    return mod;
  }

  expect((await load("inline")).default).toBe(42);
  const property = await load("property");
  expect(property.default).toBe(42);
  expect(property.bar).toBe(42);
  expect((await load("json")).default.answer).toBe(42);
  expect(typeof (await load("external")).default.join).toBe("function");
  const ns = (await load("namespace")).default;
  expect(ns.count).toBe(0);
  ns.increment();
  expect(ns.count).toBe(1);
});

it("should materialize a missing re-export as undefined", async () => {
  const mod = await import(/* webpackIgnore: true */ "./missing.mjs");
  expect(Object.keys(mod)).toEqual(["default", "missing"]);
  expect(mod.default).toBeUndefined();
  expect(mod.missing).toBeUndefined();
});
