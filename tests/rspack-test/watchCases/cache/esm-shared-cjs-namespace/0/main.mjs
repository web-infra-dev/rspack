import * as ns from "./lib.cjs";
export * as direct from "./lib.cjs?direct";
export const read = () => ns;

it("should keep namespace identity when another entry changes its imports", async () => {
  const main = await import(/* webpackIgnore: true */ "./main.mjs");
  expect(Object.keys(main).sort()).toEqual(["direct", "read"]);
  const other = await import(/* webpackIgnore: true */ "./other.mjs");
  if (WATCH_STEP === "1") expect(other.x).toBe(1);
  else {
    expect(other.ns).toBe(main.read());
    expect(other.direct).toBe(main.direct);
    expect(other.ns).not.toBe(other.direct);
  }
});
