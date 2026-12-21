export { "a-b" as value, "a.b" as other } from "./lib.cjs";

it("should read CommonJS properties by their exact names", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.value).toBe(42);
  expect(mod.other).toBe(43);
});
