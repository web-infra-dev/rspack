import { table } from "./table";
import * as ns from "./table";
import commonjs from "./commonjs";

it("should preserve lone surrogates in member keys of imported bindings", () => {
	expect(table["\uD800"]).toBe("high");
	expect(table["\uDC00"]).toBe("low");
	expect(table[`\uD800`]).toBe("high");
	expect(table["\uFFFD"]).toBe("replacement");
	expect(ns.table["\uD800"]).toBe("high");
	expect(table?.["\uD800"]).toBe("high");
	expect(table.nested["\uD800"].value).toBe("nested");
	expect(table["\uD800method"]()).toBe("high");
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
