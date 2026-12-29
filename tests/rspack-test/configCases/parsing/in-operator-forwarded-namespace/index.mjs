import * as ns from "./dep.mjs";
import assigned from "./assigned.cjs";
import early from "./early.cjs";
import either from "./either.cjs";
import forward from "./forward.cjs";
import getter from "./getter.cjs";
import maybe from "./maybe.cjs";
import holder from "./nested.cjs";
import replaced from "./replaced.cjs";

it("should give the same answer for a forwarded namespace", () => {
  expect(forward).toBe(ns);
  expect(["a" in ns, "toString" in ns]).toEqual([true, false]);
  expect(["a" in forward, "toString" in forward]).toEqual([true, false]);
  expect(["a" in holder.nested, "toString" in holder.nested]).toEqual([
    true,
    false,
  ]);
});

it("should not take a branch for a key a forwarded namespace does not have", () => {
  let value = "none";
  if ("toString" in forward) value = forward.toString;
  if ("toString" in holder.nested) value = holder.nested.toString;
  expect(value).toBe("none");
});

it("should check a replaced `module.exports` at runtime", () => {
  expect(["a" in replaced, "b" in replaced]).toEqual([false, true]);
});

it("should check which namespace is forwarded at runtime", () => {
  expect(["a" in either, "b" in either, "toString" in either]).toEqual([
    false,
    true,
    false,
  ]);
  expect(["a" in maybe, "b" in maybe, "toString" in maybe]).toEqual([
    false,
    true,
    true,
  ]);
  expect(["a" in early, "b" in early]).toEqual([false, true]);
});

it("should read the checked object once, next to a local `Object`", () => {
  const Object = {};
  expect(["toString" in getter.nested, getter.getCount(), Object]).toEqual([
    false,
    1,
    {},
  ]);
});

it("should see a namespace that is replaced by the importer", () => {
  assigned.nested = { b: 1 };
  expect([
    "a" in assigned.nested,
    "b" in assigned.nested,
    "toString" in assigned.nested,
  ]).toEqual([false, true, true]);
});
