import fs from "node:fs";
import * as ns from "./lib.js";
import { table as namedTable } from "./lib.js";

it("tree-shakes unused exports when destructuring a namespace with lone-surrogate keys", () => {
	const { keep, "\uD800": lone } = ns;
	expect(keep).toBe("correct");
	expect(lone).toBeUndefined();

	let chainedKeep, chainedLone, chainedTable;
	({ keep: chainedKeep, "\uD800": chainedLone } = { table: chainedTable } = ns);
	expect(chainedKeep).toBe("correct");
	expect(chainedLone).toBeUndefined();
	expect(chainedTable["\uD800"]).toBe("high");

	const { "\uD800": high } = namedTable;
	expect(high).toBe("high");

	const bundle = fs.readFileSync(__filename, "utf8");
	expect(bundle).not.toMatch(/UNUSED_LITERAL_MARKER_A{64}/);
});

it("keeps valid import.meta keys and folds typeof on lone-surrogate keys", () => {
	const { url, webpack, "\uD800": lone } = import.meta;
	expect(url).toMatch(/^file:\/\//);
	expect(webpack).toBe(5);
	expect(lone).toBeUndefined();

	if (typeof import.meta["\uD800"] !== "undefined") {
		require("./missing");
	}
});
