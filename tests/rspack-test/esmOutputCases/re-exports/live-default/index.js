it("should keep both default bindings live when entries share a chunk", async () => {
  const first = await import(/* webpackIgnore: true */ "./first.mjs");
  const second = await import(/* webpackIgnore: true */ "./second.mjs");
  expect(first.default).toBe(0);
  first.increment();
  expect(first.default).toBe(1);
  expect(first.value).toBe(1);
  expect(first.initial).toBe(0);
  expect(second.default).toBe(0);
  second.increment();
  expect(second.default).toBe(1);
});
