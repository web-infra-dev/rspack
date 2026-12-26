import { constant, helper, plain } from "./barrel";
import * as data from "./data.json";
import * as reexportedCommonJs from "./reexported-commonjs";
import * as reexportedObject from "./reexported-object";
import * as renamedConstant from "./renamed-constant";
import * as thenAssignedLater from "./then-assigned-later";
import * as thenNamespace from "./then-namespace";

it("should keep the then export of a re-exported namespace that is awaited before an empty pattern", async () => {
	await expect((async () => {
		const {} = await helper;
	})()).rejects.toThrow(TypeError);
	expect(globalThis.__rspack_awaited_destructuring_barrel__).toBe(true);
	delete globalThis.__rspack_awaited_destructuring_barrel__;
});

it("should keep the then export of a namespace that is awaited before a pattern", async () => {
	await expect((async () => {
		const { value } = await thenNamespace;
	})()).rejects.toThrow(TypeError);
});

it("should only keep the used exports of an awaited namespace without a then export", async () => {
	const {} = await plain;
	expect(plain.used).toBe("used");
});

it("should keep a then export that becomes a function later", async () => {
	await expect((async () => {
		const { value } = await thenAssignedLater;
	})()).rejects.toThrow(TypeError);
});

it("should only keep the used exports when then is known not to be callable", async () => {
	const { used } = await constant;
	expect(used).toBe("used");
	const { used: usedFromObject } = await reexportedObject;
	expect(usedFromObject).toBe("used");
	const { used: usedFromRenamed } = await renamedConstant;
	expect(usedFromRenamed).toBe("used");
	const { used: usedFromJson } = await data;
	expect(usedFromJson).toBe("used");
	const {} = await import("./dynamic-constant");
});

it("should keep the used exports that only a CommonJS module could provide", async () => {
	const { value } = await reexportedCommonJs;
	expect(value).toBe("value");
});
