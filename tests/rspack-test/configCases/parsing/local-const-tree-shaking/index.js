import * as Icons from "./icons";
import getter from "./getter.cjs";
import * as InNs from "./camera?in";
import * as ShortNs from "./camera?short";
import * as Values from "./values";
import { obj, unusedUsed } from "./values?nested";
import * as Unicode from "./values?unicode";
import * as ArrayKeyNs from "./camera?array-key";
import * as LongKeyNs from "./camera?long-key";
import * as BudgetNs from "./camera?budget";
import * as ComputedNs from "./camera?computed";
import * as InnerRest from "./camera?inner-rest";
import * as OuterRest from "./camera?outer-rest";
import * as BigIntNs from "./camera?bigint-key";
import * as SliceNs from "./camera?slice-key";
import * as MethodNs from "./camera?method-key";
import * as DirectNs from "./camera?direct";
import * as GetterNs from "./camera?getter";
import * as PatternNs from "./camera?pattern";
import * as Thenable from "./thenable?static";
import * as ScopedNs from "./camera?scoped";
import * as OpaqueNs from "./camera?opaque";
import * as RegexNs from "./camera?regex";
import { url, directUrl, longKeyUrl, oversizedKeyUrl, readRuntimeKey } from "./meta";

const outerKey = "Camera";
const prefix = "Cam";
const scopedKey = prefix + "era";
const String = () => "Camera";
const opaqueKey = String("Unused");
const missingKey = "miss" + "ing";
const fullKey = "missing!";
const sliced = fullKey.slice(0, 7);
const type = typeof 42;
const empty = "";
const four = empty + empty + empty + empty;
const sixteen = four + four + four + four;
const keyFromCopies = sixteen + sixteen + sixteen + sixteen + missingKey;

it("preserves export guards for statically evaluated keys", () => {
  if (MISSING_KEY in InNs) InNs.missing();
  if (missingKey in InNs) InNs.missing();
  if (keyFromCopies in InNs) InNs.missing();
  expect(sliced in SliceNs ? SliceNs[sliced]() : "absent").toBe("absent");
  if (type in InNs) InNs.number();
  const local = "missing";
  const sub = "guarded";
  if (local in Icons[sub]) Icons.guarded.missing();
  expect(local in Icons.guarded ? Icons.guarded.missing() : "absent").toBe("absent");
});

it("keeps the import reachable when the runtime namespace inherits a key", () => {
  const key = "toString";
  const read = () => key in InNs ? InNs.Camera() : "absent";
  expect(read()).toBe(key in InNs ? "camera" : "absent");
});

it("resolves computed import.meta keys in modules without imports", () => {
  expect(url).toBe(directUrl);
  expect(longKeyUrl).toBe(directUrl);
  expect(oversizedKeyUrl).toBe(directUrl);
});

it("resolves computed keys in destructuring declarations and assignments", () => {
  const key = "rspackVersion";
  var { [key]: version } = import.meta;
  let assigned;
  if (version) ({ [key]: assigned } = import.meta);
  expect([version, assigned]).toEqual([import.meta.rspackVersion, import.meta.rspackVersion]);
});

it("does not treat new.target as import.meta", () => {
  function Target(key) {
    const { [key]: value } = new.target;
    this.value = value;
  }
  expect(new Target("name").value).toBe(Target.name);
});

it("tracks both bindings for a repeated dynamic import key", async () => {
  const key = "dynamic";
  const { [key]: first, [key]: second, a } = await import("./values?dynamic");
  expect([first.Camera(), second.Unused, a]).toEqual(["camera", "unused", "a"]);
});

it("preserves thenable resolution before destructuring awaited imports", async () => {
  const key = "value";
  const { [key]: value } = await import("./thenable");
  const { [key]: fromStatic } = await Thenable;
  expect([value, fromStatic]).toEqual(["resolved", "resolved"]);
});

it("keeps the runtime result of a replaced string method", () => {
  expect(Values.runtimeKey).toBe("yes");
  const original = globalThis.String.prototype.slice;
  const { ["rspackVersion".slice(0)]: version } = import.meta;
  expect(version).toBe(import.meta.rspackVersion);
  let camera, hasCamera, urls;
  try {
    globalThis.String.prototype.slice = () => "Camera";
    const key = true ? "Unused".slice(0) : "Camera";
    camera = MethodNs[key];
    hasCamera = "missing".slice(0) in SliceNs;
    globalThis.String.prototype.slice = () => "url";
    const { ["webpack".slice(0)]: url } = import.meta;
    urls = [url, ...readRuntimeKey()];
  } finally {
    globalThis.String.prototype.slice = original;
  }
  expect(camera()).toBe("camera");
  expect(hasCamera).toBe(true);
  expect(urls).toEqual([import.meta.url, directUrl, directUrl]);
  expect(readRuntimeKey.toString()).not.toContain("main:");
  expect(SliceNs.unusedUsed).toBe(true);
});

it("keeps the JSON receiver of a computed prototype method", () => {
  const key = "map";
  expect(Icons.data.default[key](n => n * 2)).toEqual([2, 4, 6]);
});

it("keeps the receiver of a CommonJS getter", () => {
  const key = "value";
  const { [key]: value } = Icons.getter;
  expect([getter[key], value]).toEqual([123, 123]);
});

it("keeps exports inspected by inherited namespace methods", () => {
  const key = "hasOwnProperty";
  expect(DirectNs[key]("Camera")).toBe(true);
  expect(Icons.inherited[key]("Camera")).toBe(true);
});

it("keeps exports read by an inherited getter", () => {
  const key = "__rspack_test_camera__";
  Object.defineProperty(Object.prototype, key, {
    configurable: true,
    get() { return this.Camera; }
  });
  try {
    const direct = GetterNs[key];
    const { [key]: camera } = PatternNs;
    const { [key]: required } = require("./camera?require");
    expect(direct()).toBe("camera");
    expect(camera()).toBe("camera");
    expect(required()).toBe("camera");
  } finally {
    delete Object.prototype[key];
  }
});

it("keeps the required part of a mixed condition as an export guard", () => {
  function check(flag) {
    if (missingKey in InNs && flag) InNs.missing();
    return !(missingKey in InNs) || flag ? "absent" : InNs.missing();
  }
  expect(check(false)).toBe("absent");
});

it("narrows namespace reads and calls without rewriting runtime keys", () => {
  const key = "value";
  expect([obj.nested[key], unusedUsed]).toEqual([123, false]);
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
    const missing = "missing";
    const localFlag = true;
    if (localFlag) {
      const localKey = "Camera";
      const { [localKey]: Cam } = ShortNs;
      return [outerKey in InNs, missing in InNs, GetterNs[missing], localKey in ShortNs, Cam()];
    }
  }
  expect(membershipAndDestructure()).toEqual([true, false, undefined, true, "camera"]);
  expect(membershipAndDestructure.toString()).toContain("if (localFlag)");
  expect(membershipAndDestructure.toString()).toContain("[localKey]: Cam");
  expect(membershipAndDestructure.toString()).toContain("localKey in ");
  expect([InNs.unusedUsed, ShortNs.unusedUsed, ShortNs.cameraCanMangle]).toEqual([false, false, false]);
});

it("keeps other exports for rest patterns on either side of a chained assignment", () => {
  const key = "Camera";
  let inner, second;
  const { [key]: first } = ({ ...inner } = InnerRest);
  const { ...outer } = ({ [key]: second } = OuterRest);
  expect([first(), second(), inner.Unused, outer.Unused]).toEqual(["camera", "camera", "unused", "unused"]);
});

it("handles primitive keys and bails out on untracked keys", () => {
  const truth = !false, num = 12345678, nil = null, absent = undefined;
  const letter = truth ? "a" : "b";
  expect([Values[truth], Values[num], Values[nil], Values[absent], Values[`${letter}`]]).toEqual([
    "a", "b", "a", "b", "a"
  ]);
  expect([12345678n in Values, Values.unusedUsed]).toEqual([true, false]);
  const small = 12345678n;
  expect(Values[small]).toBe("b");
  const large = 170141183460469231731687303715884105728n;
  const alias = large;
  expect([alias in BigIntNs, BigIntNs.unusedUsed]).toEqual([false, true]);

  const array = ["Camera"], emoji = "😀Camera";
  const s64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  const s256 = s64 + s64 + s64 + s64;
  const tooLong = s256 + "x";
  const { [emoji.slice(2)]: slicedCam } = SliceNs;
  expect(ArrayKeyNs[array]()).toBe("camera");
  expect(ArrayKeyNs.unusedUsed).toBe(true);
  expect(tooLong in LongKeyNs).toBe(false);
  expect(LongKeyNs.unusedUsed).toBe(true);
  expect(slicedCam()).toBe("camera");

  // The final key is short, but the aliases and intermediate strings exceed 4 KiB.
  const s1024 = s256 + s256 + s256 + s256;
  const key = s1024 + s1024 + s1024 ? "Camera" : "Unused";
  expect([BudgetNs[key](), BudgetNs.unusedUsed]).toEqual(["camera", true]);
  expect(ComputedNs[`${s1024}${s1024}${s1024}` ? "Camera" : "Unused"]()).toBe("camera");
  expect(ComputedNs.unusedUsed).toBe(true);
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
    const alias = scopedKey;
    return [ScopedNs[alias](), prefix];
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
expect(() => lateKey.slice(0, 6) in SliceNs).toThrow(ReferenceError);
expect(() => {
  const { [lateKey]: camera } = ShortNs;
  return camera;
}).toThrow(ReferenceError);
const lateKey = "Camera";
