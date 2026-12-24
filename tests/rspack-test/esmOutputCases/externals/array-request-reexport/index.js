import { ns, value } from "./lib.js";

export { missing, ns, readLocal, promises } from "./lib.js";
export function read() {
  return value;
}
export function readNamespace() {
  return ns;
}

it("should allow missing external properties and keep ordinary reads live", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");
  const dep = await import(/* webpackIgnore: true */ "./dep.mjs");
  const fs = await import(/* webpackIgnore: true */ "node:fs");

  expect(Object.hasOwn(mod, "missing")).toBe(true);
  expect(mod.missing).toBeUndefined();
  expect(mod.promises).toBe(fs.promises);
  expect(mod.readLocal()).toEqual([1, 1]);
  expect(mod.read()).toBe(1);
  expect(mod.ns).toBe(dep.selected);
  expect(mod.readNamespace()).toBe(dep.selected);
  dep.replace();
  expect(mod.readLocal()).toEqual([2, 3]);
  expect(mod.read()).toBe(2);
  expect(mod.readNamespace()).toBe(dep.selected);
});
