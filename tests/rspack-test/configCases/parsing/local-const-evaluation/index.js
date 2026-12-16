import * as Values from "./dep?values";
import { target as devOnly, targetUsed } from "./dep?top-branch";
import { target as localOnly, targetUsed as localTargetUsed } from "./dep?local-branch";
import { target as helperOnly, targetUsed as helperTargetUsed } from "./dep?local-helper";

const __DEV__ = process.env.NODE_ENV !== "production";
const moduleRequest = "./dep?req";
const moduleRequestAlias = moduleRequest;
const longString = "1234567";
const longNumber = 1234567;
const lowerInfinity = "infinity";

it("prunes dead branches and resolves module requests for top-level consts", async () => {
  if (__DEV__ && devOnly()) throw new Error("dev");
  expect(targetUsed).toBe(!__INLINE_EXPORTS__);

  let bumps = 0;
  const bump = () => ++bumps;
  if (typeof (longNumber * ([bump()] === [])) !== "number") throw new Error("typeof");
  if (longNumber + 0 * ([bump()] === []) !== 1234567) throw new Error("add");
  if (longString + 0 * ([bump()] === []) !== "12345670") throw new Error("str-add");
  if ((longNumber * ([bump()] === []) ? "a" : "b") !== "b") throw new Error("cond");
  expect(bumps).toBe(4);
  if (Number("NaN") === 0) require("./non-existent-module");
  if (Number(lowerInfinity) === 1 / 0) throw new Error("infinity");

  if (__INLINE_EXPORTS__) {
    expect([require(moduleRequest).query, (await import(moduleRequestAlias)).query]).toEqual([
      "?req",
      "?req"
    ]);
  }
});

it("evaluates long top-level constants while only inlining short exports", () => {
  const readExports = () => [Values.longString, Values.longNumber, Values.default, Values.matches];
  expect(readExports()).toEqual(["1234567", 1234567, "1234567", true]);
  expect(readExports.toString()).not.toContain("1234567");
  expect(readExports.toString().includes("inlined export .matches")).toBe(__STATS_I__ === 0);
});

function callsHelper() {
  return helperOnly();
}

function localBranch() {
  const enabled = false;
  if (enabled) {
    localOnly();
    callsHelper();
  }
  return enabled;
}

it("folds function-local consts and drops helpers only their dead branches use", () => {
  expect(localBranch()).toBe(false);
  expect(localTargetUsed).toBe(!__INLINE_EXPORTS__);
  expect(helperTargetUsed).toBe(!__INLINE_EXPORTS__);
});
