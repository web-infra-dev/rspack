import config from "./config.cjs";
import data from "./data.cjs";
import json from "./data.json";
import inherited from "./inherited.cjs";
import mutated from "./mutated.cjs";
import proto from "./proto.cjs";

it("should keep the prototype keys of a CommonJS default import", () => {
  expect(["foo" in data, "valueOf" in data, "toString" in data]).toEqual([
    true,
    true,
    true,
  ]);
});

it("should see keys a CommonJS default import gains or loses at runtime", () => {
  mutated.bar = 2;
  delete mutated.foo;
  expect([
    "foo" in mutated,
    "bar" in mutated,
    "valueOf" in mutated,
    "toString" in mutated,
  ]).toEqual([false, true, true, true]);
});

it("should keep a branch that reads a key added to a CommonJS default import", () => {
  config.extra = 2;
  let value;
  if ("extra" in config) value = config.extra;
  expect(value).toBe(2);
  expect("extra" in config && config.extra).toBe(2);
});

it("should check the keys of a JSON default import at runtime", () => {
  expect(["flag" in json.nested, "toString" in json.nested]).toEqual([
    true,
    true,
  ]);
  expect("other" in json).toBe(false);
});

it("should keep the prototype a CommonJS module gives its exports", () => {
  expect("toString" in proto).toBe(false);
  expect(["foo" in inherited, "bar" in inherited]).toEqual([true, false]);
});
