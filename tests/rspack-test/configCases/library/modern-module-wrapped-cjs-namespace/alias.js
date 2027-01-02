import * as ns from "./a.cjs";
import a from "./a.cjs";
export { ns };
export * as captured from "./replace.cjs";
export const read = () => ns;

a.x = 100;

it("should share a namespace when a named CommonJS export copies a value in a cycle", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(entry.captured).toBe(entry.readCaptured());
  expect(entry.captured.value).toBe(1);
  expect(entry.x).toBe(1);
  expect(entry.copied).toBe(1);
  expect(entry.left).toBe(entry.mirror);
  expect(entry.left).toBe(ns);
  expect(entry.ns.x).toBe(100);
  expect(entry.mirror).toBe(entry.ns);
  expect(entry.read()).toBe(entry.ns);
  expect(entry.label).toBe("__RSPACK_ESM_NAMESPACE_2__(_a_cjs__rspack_import_0)");
  expect(entry.text).toBe("_a_cjs__rspack_import_0_namespace_cache = __webpack_require__.t(_a_cjs__rspack_import_0, 2)");
});

it("should keep a single namespace when both entries are wrapped", async () => {
  for (const file of ["./wrapped.mjs", "./reversed.mjs"]) {
    const entry = await import(/* webpackIgnore: true */ file);
    expect(entry.ns).toBe(entry.mirror);
    expect(entry.ns).toBe(entry.readWrapped());
  }
});

it("should forward a namespace captured by a split reader", async () => {
  const entry = await import(/* webpackIgnore: true */ "./observed.mjs");
  expect(entry.early).toBe(entry.readEarly());
  expect(entry.early.value).toBe(1);
});

it("should expose newly added names to a later factory", async () => {
  a.y = 2;
  const late = await import(/* webpackIgnore: true */ "./late.mjs");
  expect(late.readWrapped()).toBe(ns);
  expect(late.ns.y).toBe(2);
});
