import { table } from "./table";
import * as ns from "./table";
import commonjs from "./commonjs";

it("should preserve lone surrogates in member keys of imported bindings", () => {
	expect(table["\uD800"]).toBe("high");
	expect(table["\uDC00"]).toBe("low");
	expect(table[`\uD800`]).toBe("high");
	expect(table["\uFFFD"]).toBe("replacement");
	expect(ns["\uD800"]).toBeUndefined();
	expect(ns.table["\uD800"]).toBe("high");
	expect(table?.["\uD800"]).toBe("high");
	expect(table.nested["\uD800"].value).toBe("nested");
	expect(table["\uD800method"]()).toBe("high");
	expect(table["\uD800method"]().length).toBe(4);
});

it("should fold typeof for unknown import.meta keys with lone surrogates", () => {
	if (typeof import.meta["\uD800"] !== "undefined") {
		import("./missing-string");
	}
	if (typeof import.meta[`\uDC00`] !== "undefined") {
		import("./missing-template");
	}
});

it("should still evaluate dynamic import.meta keys", () => {
	let calls = 0;
	const getKey = () => {
		calls++;
		return "\uD800";
	};
	if (typeof import.meta[getKey()] !== "undefined") {
		throw new Error("Expected an unknown import.meta property");
	}
	expect(calls).toBe(1);
});

it("should preserve lone surrogates in member keys of CommonJS modules", () => {
	expect(commonjs["\uD800"]).toBe("high");
	expect(commonjs["\uFFFD"]).toBe("replacement");
	expect(commonjs.keep).toBe("keep");
	expect(require("./commonjs")["\uD800"]).toBe("high");
});

it("should preserve lone surrogates when destructuring imported bindings", () => {
	const { "\uD800": high } = table;
	const { keep, "\uD800": commonjsHigh } = commonjs;
	expect(high).toBe("high");
	expect(keep).toBe("keep");
	expect(commonjsHigh).toBe("high");
});

it("should preserve lone surrogates in member keys of dynamic imports", async () => {
	expect((await import("./table")).table["\uD800"]).toBe("high");
	expect((await import("./commonjs"))["\uD800"]).toBe("high");
});
