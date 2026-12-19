let count = 0;
export { count as default };
export function increment() {
  count++;
}

it("should keep a mutable default export live", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.default).toBe(0);
  mod.increment();
  expect(mod.default).toBe(1);
});
