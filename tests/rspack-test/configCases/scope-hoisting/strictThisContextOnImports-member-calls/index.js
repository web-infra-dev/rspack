import fs from "fs";
import * as leaf from "./leaf";
import { obj as directObj } from "./direct-obj";
import * as directObjNs from "./direct-obj-ns";
import {
	sub,
	onlyReexportSub,
	extSub,
	obj,
	mangledObj,
	subObjOnly,
	reexportCjs,
	cjsNs
} from "./reexport";
import { nested } from "./reexport2";
import cjs from "./cjs";
import { callStrictCjs, strictCjsNs } from "./strict-esm-cjs.mjs";
import arr from "./arr.json";
import data from "./data.json";
import { readInlined, readReexportInlined } from "./dead-inline";

it("should preserve this context on direct and re-exported namespaces and objects", () => {
	expect(leaf.who()).toBe(leaf);
	expect(leaf.who().val).toBe(42);

	expect(directObj.who()).toBe(directObj);
	expect(directObj.who().val).toBe(31);

	expect(directObj?.who()).toBe(directObj);
	expect(directObj?.who().val).toBe(31);

	expect(directObjNs.obj.who()).toBe(directObjNs.obj);
	expect(directObjNs.obj.who().val).toBe(37);

	expect(directObjNs.obj?.who()).toBe(directObjNs.obj);
	expect(directObjNs.obj?.who().val).toBe(37);

	expect(sub.who()).toBe(sub);
	expect(sub.who().val).toBe(42);

	expect(sub?.who()).toBe(sub);
	expect(sub?.who().val).toBe(42);

	expect(onlyReexportSub.who()).toBe(onlyReexportSub);
	expect(onlyReexportSub.who().val).toBe(123);

	expect(nested.sub.who()).toBe(nested.sub);
	expect(nested.sub.who().val).toBe(42);

	expect(nested.sub?.who()).toBe(nested.sub);
	expect(nested.sub?.who().val).toBe(42);

	expect(nested.onlyReexportSub.who()).toBe(nested.onlyReexportSub);
	expect(nested.onlyReexportSub.who().val).toBe(123);

	expect(extSub.who()).toBe(extSub);
	expect(extSub.who().val).toBe(99);

	expect(obj.who()).toBe(obj);
	expect(obj.who().val).toBe(7);

	expect(obj?.who()).toBe(obj);
	expect(obj?.who().val).toBe(7);

	expect(sub.obj.who()).toBe(obj);
	expect(sub.obj.who().val).toBe(7);

	expect(mangledObj.who()).toBe(mangledObj);
	expect(mangledObj.who().val).toBe(17);

	expect(subObjOnly.obj.who()).toBe(mangledObj);
	expect(subObjOnly.obj.who().val).toBe(17);
});

it("should handle CJS, JSON, and ASI-unsafe default import calls", () => {
	expect(cjs.who()).toBe(cjs);
	expect(cjs.who().val).toBe(55);

	expect(cjs?.who()).toBe(cjs);
	expect(cjs?.who().val).toBe(55);

	expect(cjs.who?.()).toBe(cjs);
	expect(cjs.who?.().val).toBe(55);

	expect(reexportCjs.who()).toBe(cjs);
	expect(reexportCjs.who().val).toBe(55);

	expect(cjsNs.who()).toBe(cjs);
	expect(cjsNs.who().val).toBe(55);

	expect(strictCjsNs.default.who()).toBe(cjs);
	expect(strictCjsNs.default.who().val).toBe(55);

	expect(callStrictCjs()).toBe(cjs);
	expect(callStrictCjs().val).toBe(55);

	let asiCalled = false;
	const guard = () => {
		asiCalled = true;
		return { who: () => null };
	}
	cjs.who()
	expect(asiCalled).toBe(false);
	expect(typeof guard).toBe("function");

	expect(arr.map(x => x * 2)).toEqual([2, 4, 6]);
	expect(arr?.map(x => x * 2)).toEqual([2, 4, 6]);
	expect(data.items.map(x => x + 1)).toEqual([3, 5, 7]);
	expect(data.items?.map(x => x + 1)).toEqual([3, 5, 7]);
	expect(data.nested.text.toUpperCase()).toBe("JSON");
});

it("should handle inlined export method calls and dead-code calls", () => {
	expect(readInlined()).toBe("3:HELLO");
	expect(readReexportInlined()).toBe("15:REEXPORT-INLINED");
});

if (__filename.endsWith("bundle.0.js")) {
	it("should not create unnecessary namespace objects when concatenated", () => {
		const content = fs.readFileSync(__filename, "utf-8");
		expect(content).toMatch(/^;\/\/ CONCATENATED MODULE: \.\/index\.js$/m);
		expect(content).not.toMatch(/^\/\/ NAMESPACE OBJECT: \.\/reexport\.js$/m);
		expect(content).not.toMatch(/^\/\/ NAMESPACE OBJECT: \.\/reexport2\.js$/m);
		expect(content).not.toMatch(
			/^\/\/ NAMESPACE OBJECT: \.\/leaf-obj-only\.js$/m
		);
		expect(content).not.toMatch(/^\/\/ NAMESPACE OBJECT: \.\/direct-obj\.js$/m);
		expect(content).not.toMatch(
			/^\/\/ NAMESPACE OBJECT: \.\/direct-obj-ns\.js$/m
		);
		expect(content).not.toMatch(
			/^\/\/ NAMESPACE OBJECT: \.\/leaf-inlined\.js$/m
		);
		expect(content).not.toMatch(
			/^\/\/ NAMESPACE OBJECT: \.\/leaf-inlined-reexport\.js$/m
		);
		expect(content).not.toMatch(
			/^\/\/ NAMESPACE OBJECT: \.\/reexport-inlined\.js$/m
		);
		expect(content).not.toMatch(
			/^\/\/ webpack\/runtime\/create_fake_namespace_object$/m
		);
		expect(content.match(/^\/\/ NAMESPACE OBJECT: .+$/gm)).toEqual([
			"// NAMESPACE OBJECT: ./leaf.js",
			"// NAMESPACE OBJECT: ./leaf-only-reexport.js"
		]);
	});
}
