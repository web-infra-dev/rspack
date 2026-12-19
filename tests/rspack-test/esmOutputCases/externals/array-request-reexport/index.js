import { value } from "./lib.js";

export { ns, readLocal, promises } from "./lib.js";
export function read() {
  return value;
}

it("should read the selected external again after reassignment", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  const dep = await import(/* webpackIgnore: true */ "./dep.mjs");
  const fs = await import(/* webpackIgnore: true */ "node:fs");

  expect(mod.promises).toBe(fs.promises);
  expect(mod.readLocal()).toEqual([1, 1]);
  expect(mod.read()).toBe(1);
  expect(mod.ns).toBe(dep.selected);
  dep.replace();
  expect(mod.readLocal()).toEqual([2, 3]);
  expect(mod.read()).toBe(2);
  expect(mod.ns).toBe(dep.selected);
});
