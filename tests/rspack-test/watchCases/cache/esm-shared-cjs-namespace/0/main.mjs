import * as ns from "./lib.cjs";
import "./lib.cjs?side";
import replace from "./replace.cjs";
export * as direct from "./lib.cjs?direct";
export const read = () => ns;

it("should keep namespace identity when another entry changes its imports", async () => {
  const main = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(Object.keys(main).sort()).toEqual(["direct", "read"]);
  expect(main.read()).not.toHaveProperty("y");
  main.read().add();
  const other = await import(/* webpackIgnore: true */ "./other.mjs");
  if (WATCH_STEP === "1") expect(other.x).toBe(1);
  else {
    expect(other.ns).toBe(main.read());
    expect(other.ns.y).toBe(2);
    expect(other.direct).toBe(main.direct);
    expect(other.ns).not.toBe(other.direct);
  }
  const a = await import(/* webpackIgnore: true */ "./a.mjs");
  replace();
  const b = await import(/* webpackIgnore: true */ "./b.mjs");
  expect(a.ns.x).toBe(1);
  expect(b.ns.x).toBe(2);
  expect(b.direct.x).toBe(2);
  expect(main.direct.x).toBe(1);
});
