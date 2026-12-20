function assign(target) {
  target.exports = 42;
}
assign(globalThis.setupRan && globalThis.esmSetup ? module : {});
delete globalThis.setupRan;
delete globalThis.esmSetup;

it("should execute setup and expose only the last entry's default", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.default).toBe(42);
});

it("should run the setup only when its entry is loaded", async () => {
  const consumer = await import(/* webpackIgnore: true */ "./consumer.mjs");
  expect(globalThis.aliasSetup).toBeUndefined();
  const alias = await import(/* webpackIgnore: true */ "./alias.mjs");
  expect(globalThis.aliasSetup).toBe(true);
  delete globalThis.aliasSetup;
  expect(consumer.value).toBe(alias.default);
  expect(alias.default.reads).toBe(1);
});

it("should keep named exports alongside a replaced CommonJS object", async () => {
  const mixed = await import(/* webpackIgnore: true */ "./mixed.mjs");
  const forwarded = await import(/* webpackIgnore: true */ "./forwarded.mjs");
  const iife = await import(/* webpackIgnore: true */ "./iife.mjs");

  expect(mixed.default.value).toBe(42);
  expect(mixed.other).toBe(43);
  expect(mixed.default.other).toBe(mixed.other);
  expect(forwarded.default).toBe(44);
  expect(iife.default).toBe(45);
});

it("should leave a read-only script without library exports", async () => {
  const reads = await import(/* webpackIgnore: true */ "./reads.mjs");

  expect(Object.keys(reads)).toEqual([]);
});
