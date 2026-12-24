import * as local from "./lib.cjs";

export { value, default as object } from "./lib.cjs";
export { local as ns };

local.default.value = 100;

it("should forward CommonJS exports from the chunk containing the entry", async () => {
  const main = await import(/* webpackIgnore: true */ "./main.mjs");
  const reversed = await import(/* webpackIgnore: true */ "./reversed.mjs");

  for (const mod of [main, reversed]) {
    expect(mod.value).toBe(42);
    expect(mod.object.value).toBe(100);
    expect(mod.ns).toBe(local);
    expect(mod.ns.default).toBe(mod.object);
  }

  const other = await import(/* webpackIgnore: true */ "./other.mjs");
  expect(other.answer).toBe(43);
  expect(other.default.answer).toBe(43);
  const entry = await import(/* webpackIgnore: true */ "./local.mjs");
  expect(entry.ns).toBe(entry.read());
  await expect(
    import(/* webpackIgnore: true */ "./guarded.mjs")
  ).rejects.toThrow("guarded entry only");
});
