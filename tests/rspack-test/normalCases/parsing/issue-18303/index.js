import { simple, table, methods } from "./table.js";
import * as ns from "./table.js";
import * as replacementNs from "./replacement.js";

it("preserves lone surrogates in ESM member accesses", () => {
	expect(simple["\uD800"]).toBe("high");
	expect(table["\uD800"]).toBe("high");
	expect(table["\uDC00"]).toBe("low");
	expect(table[`\uD800`]).toBe("high");
	expect(ns.table["\uD800"]).toBe("high");
	expect(table["\uD800"]?.length).toBe(4);
	expect(methods["\uD800"]()).toBe("high-method");
});

it("preserves lone surrogates when destructuring imported namespaces", () => {
	const { "\uD800": lone, "\uFFFD": repl } = replacementNs;
	expect(lone).toBeUndefined();
	expect(repl).toBe("replacement");
});

it("preserves lone surrogates in CommonJS member accesses and exports", () => {
	expect(require("./cjs.js")["\uD800"]).toBe("cjs-high");
	const key = "\uD800";
	expect(require("./cjs-prop.js")[key]).toBe("cjs-prop-high");
	expect(require("./cjs-prop.js")["\uD800"]).toBe("cjs-prop-high");
});
