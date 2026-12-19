function assign(target) {
  target.exports = 42;
}
assign(module);

it("should expose a whole CommonJS assignment as the entry default", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.default).toBe(42);
});

it("should keep named exports alongside a replaced CommonJS object", async () => {
  const mixed = await import(/* webpackIgnore: true */ "./mixed.mjs");
  const forwarded = await import(/* webpackIgnore: true */ "./forwarded.mjs");

  expect(mixed.default.value).toBe(42);
  expect(mixed.other).toBe(43);
  expect(mixed.default.other).toBe(mixed.other);
  expect(forwarded.default).toBe(44);
});

it("should leave a read-only script without library exports", async () => {
  const reads = await import(/* webpackIgnore: true */ "./reads.mjs");

  expect(Object.keys(reads)).toEqual([]);
});
