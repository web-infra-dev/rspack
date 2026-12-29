import * as local from "./lib.cjs";
import { answer } from "./other.cjs";

export { value, default as object } from "./lib.cjs";
export { local as ns };
export * as other from "./other.cjs";
local.default.value = 100;

it("should forward CommonJS exports from the chunk containing the entry", async () => {
  for (const file of ["./main.mjs", "./reversed.mjs", "./moved.mjs"]) {
    const mod = await import(/* webpackIgnore: true */ file);
    const read = mod.readOther();
    expect([mod.value, mod.object.value, read.value]).toEqual([42, 100, 100]);
    expect(mod.ns).toBe(local);
    expect(mod.ns.default).toBe(mod.object);
    expect(mod.other).toBe(read.other);
  }

  const other = await import(/* webpackIgnore: true */ "./other.mjs");
  expect(answer).toBe(43);
  expect(other).toMatchObject({ answer: 43, default: { answer: 43 } });
  expect((await other.load()).named).toBe(7);
  const entry = await import(/* webpackIgnore: true */ "./local.mjs");
  expect(entry).toMatchObject({ value: 42, named: 7 });
  expect(entry.ns).toBe(entry.read().ns);
  expect(entry.other).toBe(entry.read().other);
  expect(entry.otherAlias).toBe(entry.read().other);
  expect((await entry.load()).ns).toBe(local);
  const target = await import("./target.js");
  expect({ ...target }).toEqual({ flag: true, run: expect.any(Function) });
  await expect(import(/* webpackIgnore: true */ "./guarded.mjs")).rejects.toThrow("guarded entry only");
});
