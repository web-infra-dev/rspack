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

	let keep, x, destructuredTable;
	({ keep, "\uD800": x } = { table: destructuredTable } = ns);
	expect(keep).toBe("correct");
	expect(x).toBeUndefined();
	expect(destructuredTable["\uD800"]).toBe("high");

	let keepWithRest, rest, restTable;
	({ keep: keepWithRest, ...rest } = { table: restTable } = ns);
	expect(keepWithRest).toBe("correct");
	expect(rest.table).toBe(restTable);

	const { "\uD800": highFromNamed } = table;
	expect(highFromNamed).toBe("high");
});

it("preserves valid keys when destructuring dynamic imports with lone surrogates", async () => {
	const { "\uD800": lone, keep } = await import("./table.js");
	expect(lone).toBeUndefined();
	expect(keep).toBe("correct");
});

it("handles lone surrogates on import.meta with default settings", () => {
	const { url, webpack, "\uD800": lone } = import.meta;
	expect(url).toMatch(/^file:\/\//);
	expect(webpack).toBe(5);
	expect(lone).toBeUndefined();

	if (typeof import.meta["\uD800"] !== "undefined") {
		require("./missing-should-be-folded");
	}
	if (typeof import.meta[`\uD800`] !== "undefined") {
		require("./missing-template-should-be-folded");
	}
	if (import.meta["\uD800"] !== undefined) {
		require("./missing-value-should-be-folded");
	}
});

it("preserves lone surrogates in CommonJS member accesses and exports", () => {
	expect(require("./cjs.js")["\uD800"]).toBe("cjs-high");
	const key = "\uD800";
	expect(require("./cjs-prop.js")[key]).toBe("cjs-prop-high");
	expect(require("./cjs-prop.js")["\uD800"]).toBe("cjs-prop-high");
});
