import * as local from "./lib.cjs";
import * as sharedOther from "./other.cjs";

export { value, default as object } from "./lib.cjs";
export { local as ns };
local.default.value = 100;

it("should forward CommonJS exports from the chunk containing the entry", async () => {
  for (const file of ["./main.mjs", "./reversed.mjs"]) {
    const mod = await import(/* webpackIgnore: true */ file);
    expect(mod.value).toBe(42);
    expect(mod.object.value).toBe(100);
    expect(mod.ns).toBe(local);
    expect(mod.ns.default).toBe(mod.object);
  }

  const other = await import(/* webpackIgnore: true */ "./other.mjs");
  expect(Reflect.get(sharedOther, "answer")).toBe(43);
  expect(other.answer).toBe(43);
  expect(other.default.answer).toBe(43);
  expect((await other.load()).named).toBe(7);
  const entry = await import(/* webpackIgnore: true */ "./local.mjs");
  expect(entry.value).toBe(42);
  expect(entry.named).toBe(7);
  expect(entry.ns).toBe(entry.read().ns);
  expect(entry.other).toBe(entry.read().other);
  expect(entry.otherAlias).toBe(entry.read().other);
  expect((await entry.load()).ns).toBe(local);
  const target = await import("./target.js");
  expect(typeof target.run).toBe("function");
  expect(Object.keys(target)).toEqual(["run"]);
  const guarded = import(/* webpackIgnore: true */ "./guarded.mjs");
  await expect(guarded).rejects.toThrow("guarded entry only");
});
