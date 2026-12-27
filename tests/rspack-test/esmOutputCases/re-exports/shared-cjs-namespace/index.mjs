import * as ns from "./lib.cjs";
import * as number from "./number.cjs";
import * as other from "./number.cjs?other";
export { ns, number };

it("should share CommonJS namespaces with a split import() target", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  const loaded = await import("./publisher.mjs");
  expect(ns).toBe(entry.ns);
  expect(ns).toBe(loaded.ns);
  expect(number.default).toBeNaN();
  expect(number).toBe(loaded.number);
  expect(other).toBe(loaded.other);
  expect(loaded.other).not.toBe(number);
});
