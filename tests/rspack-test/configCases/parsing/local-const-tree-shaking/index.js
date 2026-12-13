import * as Icons from "./icons";
import * as InNs from "./camera?in";
import * as ShortNs from "./camera?short";
import * as Values from "./values";
import * as Unicode from "./values?unicode";
import * as ArrayKeyNs from "./camera?array-key";
import * as LongKeyNs from "./camera?long-key";
import * as SliceNs from "./camera?slice-key";
import * as ScopedNs from "./camera?scoped";
import * as OpaqueNs from "./camera?opaque";
import * as RegexNs from "./camera?regex";
import { url, directUrl } from "./meta";

const outerKey = "Camera";
const prefix = "Cam";
const scopedKey = prefix + "era";
const String = () => "Camera";
const opaqueKey = String("Unused");
const missingKey = "miss" + "ing";
const fullKey = "missing!";
const sliced = fullKey.slice(0, 7);
const type = typeof 42;

it("preserves export guards for statically evaluated keys", () => {
  if (MISSING_KEY in InNs) InNs.missing();
  if ("missing!".slice(0, 7) in InNs) InNs.missing();
  if (missingKey in InNs) InNs.missing();
  if (sliced in InNs) InNs.missing();
  if (fullKey.slice(0, 7) in InNs) InNs.missing();
  if (type in InNs) InNs.number();
  const local = "missing";
  const sub = "sub";
  if (local in Icons[sub]) Icons.sub.missing();
  expect(local in Icons.sub ? Icons.sub.missing() : "absent").toBe("absent");
});

it("keeps the import reachable when the runtime namespace inherits a key", () => {
  const key = "toString";
  const read = () => key in InNs ? InNs.Camera() : "absent";
  expect(read()).toBe(key in InNs ? "camera" : "absent");
});

it("resolves computed import.meta keys in modules without imports", () => {
  expect(url).toBe(directUrl);
});

it("keeps the JSON receiver of a computed prototype method", () => {
  const key = "map";
  expect(Icons.data.default[key](n => n * 2)).toEqual([2, 4, 6]);
});

it("keeps the required part of a mixed condition as an export guard", () => {
  function check(flag) {
    if (missingKey in InNs && flag) InNs.missing();
    return !(missingKey in InNs) || flag ? "absent" : InNs.missing();
  }
  expect(check(false)).toBe("absent");
});

it("narrows namespace reads and calls without rewriting runtime keys", () => {
  const readOuter = () => Icons[outerKey];
  function members() {
    const prefix = "Cam";
    const key = prefix + "era";
    const sub = "sub";
    return [Icons[key], Icons[key](), Icons.sub[key], Icons[prefix + "era"], Icons[sub][key]];
  }
  const [camera, res, nested, composite, chained] = members();
  expect([res, camera(), nested(), composite, chained, readOuter()]).toEqual([
    "camera", "camera", "camera", camera, nested, camera
  ]);
  expect([Icons.unusedUsed, Icons.sub.unusedUsed]).toEqual([false, false]);
  expect(members.toString()).toMatch(/\[key\],\s*[\w$]+\[key\]\(\),/);
  expect(readOuter.toString()).toContain("[outerKey]");
});

it("keeps runtime keys in membership checks and destructuring", () => {
  function membershipAndDestructure() {
    const localKey = "Camera";
    const missing = "missing";
    const localFlag = true;
    if (localFlag) {
      const { [localKey]: Cam } = ShortNs;
      return [outerKey in InNs, missing in InNs, InNs[missing], localKey in ShortNs, Cam()];
    }
  }
  expect(membershipAndDestructure()).toEqual([true, false, undefined, true, "camera"]);
  expect(membershipAndDestructure.toString()).toContain("if (localFlag)");
  expect(membershipAndDestructure.toString()).toContain("[localKey]: Cam");
  expect(membershipAndDestructure.toString()).toContain("localKey in ");
  expect([InNs.unusedUsed, ShortNs.unusedUsed, ShortNs.cameraCanMangle]).toEqual([false, false, false]);
});

it("handles primitive keys and bails out on untracked keys", () => {
  const truth = !false, num = 12345678, nil = null, absent = undefined;
  const letter = truth ? "a" : "b";
  expect([Values[truth], Values[num], Values[nil], Values[absent], Values[`${letter}`]]).toEqual([
    "a", "b", "a", "b", "a"
  ]);
  expect([12345678n in Values, Values.unusedUsed]).toEqual([true, false]);

  const array = ["Camera"], emoji = "😀Camera";
  const s64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  const tooLong = s64 + s64 + s64 + s64 + "x";
  const { [emoji.slice(2)]: slicedCam } = SliceNs;
  expect(ArrayKeyNs[array]()).toBe("camera");
  expect(ArrayKeyNs.unusedUsed).toBe(true);
  expect(tooLong in LongKeyNs).toBe(false);
  expect(LongKeyNs.unusedUsed).toBe(true);
  expect(slicedCam()).toBe("camera");
});

it("distinguishes lone surrogates from the replacement character in property keys", () => {
  const key = "\uD800";
  const { [`\uD800`]: value } = Unicode;
  expect("\uFFFD" in Unicode).toBe(true);
  expect("\uD800" in Unicode).toBe(false);
  expect(Unicode[key]).toBeUndefined();
  expect(Unicode["\uD800"]).toBeUndefined();
  expect(Unicode[`\uD800`]).toBeUndefined();
  expect(value).toBeUndefined();
});

it("resolves identifiers in the scope of the initializer", () => {
  function read(prefix) {
    return [ScopedNs[scopedKey](), prefix];
  }
  expect(read("Unused")).toEqual(["camera", "Unused"]);
  expect(ScopedNs.unusedUsed).toBe(false);
  expect(OpaqueNs[opaqueKey]()).toBe("camera");
  expect(OpaqueNs.unusedUsed).toBe(true);
});

it("keeps calls to a shadowed built-in in computed keys", () => {
  let calls = 0;
  function String() {
    calls++;
    return "Camera";
  }
  expect(String("missing") in OpaqueNs).toBe(true);
  const { [String("missing")]: camera } = OpaqueNs;
  expect(camera()).toBe("camera");
  expect(calls).toBe(2);
});

it("preserves runtime coercion of regular expression keys", () => {
  const original = RegExp.prototype.toString;
  let calls = 0;
  try {
    RegExp.prototype.toString = () => {
      calls++;
      return "Camera";
    };
    const has = /abc/ in RegexNs;
    const { [/abc/]: camera } = RegexNs;
    expect([has, camera(), calls]).toEqual([true, "camera", 2]);
  } finally {
    RegExp.prototype.toString = original;
  }
});

// Run during module evaluation, before the top-level binding is initialized.
expect(() => ShortNs[lateKey]).toThrow(ReferenceError);
expect(() => lateKey in ShortNs).toThrow(ReferenceError);
expect(() => lateKey.slice(0, 6) in ShortNs).toThrow(ReferenceError);
expect(() => {
  const { [lateKey]: camera } = ShortNs;
  return camera;
}).toThrow(ReferenceError);
const lateKey = "Camera";
