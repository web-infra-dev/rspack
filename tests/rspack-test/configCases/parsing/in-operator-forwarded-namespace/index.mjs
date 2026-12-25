import * as ns from "./dep.mjs";
import forward from "./forward.cjs";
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
