import * as ns from "./lib.cjs";
import * as number from "./number.cjs";
import * as other from "./number.cjs?other";
export { ns, number };
export * as captured from "./replace.cjs";

it("should share CommonJS namespaces with a split import() target", async () => {
  const entry = await import(/* webpackIgnore: true */ "./main.mjs");
  const loaded = await import("./publisher.mjs");
  expect(entry.captured).toBe(entry.read());
  expect(entry.captured.value).toBe(1);
  const changed = await import(/* webpackIgnore: true */ "./changed.mjs");
  expect(changed.ns.default.value).toBe(2);
  const second = await import(/* webpackIgnore: true */ "./second.mjs");
  expect(second.ns.default).toBe(changed.ns.default);
  expect(second.ns).toBe(changed.ns);
  entry.captured.default.replace(entry.captured.default);
  const restored = await import(/* webpackIgnore: true */ "./restored.mjs");
  expect(restored.ns).toBe(entry.captured);
  expect(ns).toBe(entry.ns);
  expect(ns).toBe(loaded.ns);
  expect(number.default).toBeNaN();
  expect(number).toBe(loaded.number);
  expect(other).toBe(loaded.other);
  expect(loaded.other).not.toBe(number);
});
