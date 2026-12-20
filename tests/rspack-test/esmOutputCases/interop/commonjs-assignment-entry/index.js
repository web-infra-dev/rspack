function assign(target) {
  target.exports = 42;
}
assign(globalThis.setupRan ? module : {});
delete globalThis.setupRan;

it("should execute setup and expose only the last entry's default", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.default).toBe(42);
});

it("should expose replacements through IIFE parameters and local aliases", async () => {
  const iife = await import(/* webpackIgnore: true */ "./iife.mjs");
  const alias = await import(/* webpackIgnore: true */ "./alias.mjs");

  expect(iife.default).toBe(45);
  expect(alias.default.value).toBe(46);
});

it("should share the default getter result across entries after extraction", async () => {
  const consumer = await import(/* webpackIgnore: true */ "./consumer.mjs");
  const alias = await import(/* webpackIgnore: true */ "./alias.mjs");
  expect(consumer.value).toBe(alias.default);
  expect(alias.default.reads).toBe(1);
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
