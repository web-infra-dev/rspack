import * as ns from "./lib";

const key = undefined;

it("respects DefinePlugin replacements when tracking import keys", () => {
  const { [key]: value } = ns;
  expect(key).toBe("val");
  expect(undefined in ns).toBe(true);
  expect(key in ns).toBe(true);
  expect(ns[key]).toBe(123);
  expect(value).toBe(123);
});

it("recognizes a guarded import even when usedExports is disabled", () => {
  const missing = "missing";
  expect(missing in ns ? ns.missing() : "absent").toBe("absent");
});
