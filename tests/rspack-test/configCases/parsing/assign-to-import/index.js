import { createRequire } from "node:module";
import { a, a as alias, obj } from "./module.mjs";
import value from "./module.mjs?inline";
import * as ns from "./module.mjs";
import { separate } from "./separate.mjs";

it("should only emit a throwing setter for a concatenated binding", () => {
	const write = () => (value = 2);
	const writeSeparate = () => (separate = 2);
	expect(write.toString().includes("set v(")).toBe(__STATS_I__ >= 2);
	expect(writeSeparate.toString()).not.toContain("set v(");
	expect(write).toThrow(TypeError);
	expect(writeSeparate).toThrow(TypeError);
	expect(value).toBe(0);
	expect(separate).toBe(1);
});

it("should evaluate the right hand side before rejecting an import write", () => {
	let next = 1;
	let thrown;
	try {
		a = ++next;
	} catch (error) {
		thrown = error;
	}
	expect(thrown).toBeInstanceOf(TypeError);
	expect(next).toBe(2);
	expect(a).toBe(1);
	expect(() => alias++).toThrow(TypeError);
	expect(() => (a += 2)).toThrow(TypeError);
	expect(ns.a).toBe(1);
});

it("should throw only when an assignment actually writes", () => {
	expect((a ||= 2)).toBe(1);
	expect((value &&= 2)).toBe(0);
	expect(() => (a &&= 2)).toThrow(TypeError);
	for (a of []) {}
	expect(() => {
		for (ns of [1]) {}
	}).toThrow(TypeError);
	expect(() => {
		for (alias in { key: 1 }) {}
	}).toThrow(TypeError);
	expect(() => {
		for ({ a } of [{ a: 2 }]) {}
	}).toThrow(TypeError);
	expect(() => ([value] = [1])).toThrow(TypeError);
	expect(() => ({ a } = { a: 2 })).toThrow(TypeError);
	expect(a).toBe(1);
});

it("should preserve the import when assigning a createRequire result", () => {
	expect(() => {
		const req = (a = createRequire(import.meta.url));
		return req;
	}).toThrow(TypeError);
	expect(a).toBe(1);
});

it("should use the built-in TypeError even when the name is shadowed", () => {
	function write(TypeError) {
		a = 2;
	}
	expect(() => write(Error)).toThrow(TypeError);
});

it("should allow writes to shadowed bindings and properties of imported objects", () => {
	function update(a) {
		a = 2;
		return a;
	}
	obj.value = update(a);
	expect(obj.value).toBe(2);
	expect(a).toBe(1);
});
