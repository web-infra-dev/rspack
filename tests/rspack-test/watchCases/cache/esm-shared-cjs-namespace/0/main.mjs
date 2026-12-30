import * as ns from "./lib.cjs";
export { ns };

it("should keep namespace identity when another entry changes its imports", async () => {
  const other = await import(/* webpackIgnore: true */ "./other.mjs");
  if (WATCH_STEP === "1") expect(other.x).toBe(1);
  else expect(other.ns).toBe(ns);
});
