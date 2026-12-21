import value, { a, b as renamed } from "./dep";
import * as ns from "./dep";
import { canMangleInner, inner, json, read, reexportedJson } from "./barrel";
import * as strict from "./strict.mjs";
import { flagged, json as strictJson, write } from "./strict.mjs";
import * as loose from "./flagged.cjs";
import { child } from "./flagged.cjs";
import data from "./data.json";

it("should reject writes to imports without changing live bindings", () => {
	expect(() => (value = 42)).toThrow(TypeError);
	expect(() => (a = 2)).toThrow(TypeError);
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
	expect(canMangleInner).toBe(true);
	expect(inner.canMangleObject ||= false).toBe(true);
	expect(() => (inner.missing = 2)).toThrow(TypeError);
	expect(delete inner.missing).toBe(true);
	expect(ns.a).toBe(1);
});

it("should coerce a dynamic namespace key on read and again on write", () => {
	const order = [];
	const key = {
		toString() {
			order.push("key");
			return "missing";
		}
	};
	expect(() => (strict[key] ??= order.push("rhs"))).toThrow(TypeError);
	expect(order).toEqual(["key", "rhs", "key"]);
	expect(() => (strict[class {
		static [Symbol.toPrimitive]() {
			return this.name ? "write" : "missing";
		}
	}] ||= 1)).toThrow(TypeError);
});

it("should isolate computed writes from globals and inherited properties", () => {
	expect(typeof __rspack_namespace_ref__).toBe("undefined");
	Object.defineProperty(Object.prototype, "key", { value: 1, configurable: true });
	try {
		strict[String("write")] ||= 1;
	} finally {
		delete Object.prototype.key;
	}
});

it("should keep CommonJS exports and require re-exports writable", () => {
	const key = String("extra");
	child[key] = 2;
	expect(child.extra).toBe(2);
	loose[key] = 3;
	expect(loose[key]).toBe(3);
	expect(() => (flagged[key] = 4)).toThrow(TypeError);
});

it("should preserve the default of a CommonJS namespace re-exported by strict ESM", () => {
	const copy = flagged;
	expect(flagged.default).toBe(copy.default);
	expect(flagged.default.default).toBe("inner");
});

it("should keep exported objects writable and tree-shake unused keys", () => {
	expect(ns.canMangleObject).toBe(true);
	ns.obj.x = 2;
	expect(() => (data = 2)).toThrow(TypeError);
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
