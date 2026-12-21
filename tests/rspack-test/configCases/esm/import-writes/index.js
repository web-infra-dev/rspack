import value, { a, b as renamed } from "./dep";
import * as ns from "./dep";
import { inner, json, read, reexportedJson } from "./barrel";
import { json as strictJson, write } from "./strict-json.mjs";
import data from "./data.json";

const globalThis = 42;

it("should reject writes to imports without changing live bindings", () => {
	const writeDefault = TypeError => (value = globalThis);
	expect(() => writeDefault(RangeError)).toThrow(TypeError);
	expect(() => (a = URL)).toThrow(TypeError);
	expect(() => (a += 1)).toThrow(TypeError);
	expect(() => a++).toThrow(TypeError);
	expect(() => ({ a } = { a: 2 })).toThrow(TypeError);
	expect(() => {
		for (a of [2]) {}
	}).toThrow(TypeError);
	expect(read()).toBe(1);
});

it("should evaluate the RHS only when a write is attempted", () => {
	let calls = 0;
	expect(a ||= ++calls).toBe(1);
	expect(a ??= ++calls).toBe(1);
	expect(calls).toBe(0);
	expect(() => (a &&= ++calls)).toThrow(TypeError);
	expect(calls).toBe(1);
});

it("should infer class names only for unparenthesized targets", () => {
	const names = [];
	expect(() => {
		renamed = class { static { names.push(this.name); } };
	}).toThrow(TypeError);
	expect(() => {
		(a) &&= class { static { names.push(this.name); } };
	}).toThrow(TypeError);
	expect(() => {
		[a = class { static { names.push(this.name); } }] = [];
	}).toThrow(TypeError);
	expect(() => {
		[(a) = class { static { names.push(this.name); } }] = [];
	}).toThrow(TypeError);
	expect(names).toEqual(["renamed", "", "a", ""]);
});

it("should preserve read-only namespace properties through re-exports", () => {
	expect(() => delete ns.a).toThrow(TypeError);
	expect(() => (ns.a = 2)).toThrow(TypeError);
	expect(() => (ns.b = 3)).toThrow(TypeError);
	expect(() => ns.a++).toThrow(TypeError);
	expect(() => ([ns.a] = [2])).toThrow(TypeError);
	expect(() => (inner.a = 2)).toThrow(TypeError);
	expect(() => (inner.missing = 2)).toThrow(TypeError);
	expect(delete inner.missing).toBe(true);
	expect(ns.a).toBe(1);
});

it("should keep exported objects writable and tree-shake unused keys", () => {
	expect(ns.canMangleObject).toBe(true);
	ns.obj.x = 2;
	data.x = 2;
	expect(ns.obj.x).toBe(2);
	expect(data.x).toBe(2);
	expect(delete ns.obj.x).toBe(true);
	const source = require("fs").readFileSync(__filename, "utf8");
	expect(source).not.toMatch(/unused-json-\d+/);
});

it("should distinguish JSON namespaces from their mutable defaults", () => {
	expect(() => (json.extra = 3)).toThrow(TypeError);
	json.default.extra = 7;
	expect(json.default.extra).toBe(7);
	expect(write).toThrow(TypeError);
	expect(() => (strictJson.x ||= 7)).toThrow(TypeError);
	expect(delete reexportedJson.x).toBe(true);
	expect(strictJson.nested).toBeUndefined();
	expect(() => (strictJson.nested.value = 7)).toThrow(TypeError);
	expect(strictJson.default.nested.value).toBe(1);
});
