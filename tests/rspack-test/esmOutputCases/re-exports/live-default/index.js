export { café, café as default, default as initial, increment } from "./counter.js";

it("should keep a Unicode binding live as a named and default export", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.default).toBe(0);
  expect(mod.initial).toBe(0);
  mod.increment();
  expect(mod.default).toBe(1);
  expect(mod.café).toBe(1);
  expect(mod.initial).toBe(0);
});
