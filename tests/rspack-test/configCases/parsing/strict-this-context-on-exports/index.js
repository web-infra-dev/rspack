import "./calls";

const required = [
	require("./exporter-loose"),
	require("./exporter-strict"),
	require("./exporter-auto"),
	require("./star-loose"),
	require("./barrel-auto"),
	require("./barrel-loose"),
	require("./default-of-import"),
	require("./cjs-loose"),
	require("./cjs-auto"),
	require("./cjs-require")
];

const source = require("fs").readFileSync(__filename, "utf-8");
const access = (module, name) =>
	`[\\w$]*${module}[\\w$]*(?:\\.${name}|\\["${name}"\\])`;
const bare = (module, name, open) =>
	new RegExp(`(?<![\\w$])${access(module, name)}${open}`);
const wrapped = (module, name, open) =>
	new RegExp(`\\(0,\\s*${access(module, name)}\\)${open}`);

it("should drop the wrapper for this-free exports and for every export when strictThisContextOnExports is false", () => {
	expect(required.length).toBe(10);
	for (const [module, name, open] of [
		["exporter_loose", "declaredCall", "\\("],
		["exporter_loose", "declaredTag", "`"],
		["exporter_loose", "default", "\\("],
		["exporter_strict", "strictCall", "\\("],
		["exporter_auto", "autoCall", "\\("],
		["barrel_auto", "viaBarrel", "\\("],
		["barrel_auto", "viaStar", "\\("],
		["cjs_loose", "cjsCall", "\\("],
		["cjs_loose", "definedCall", "\\("],
		["cjs_require", "cjsCall", "\\("]
	]) {
		expect(source).toMatch(bare(module, name, open));
		expect(source).not.toMatch(wrapped(module, name, open));
	}
	for (const [module, name, open] of [
		["exporter_strict", "strictThis", "\\("],
		["exporter_auto", "autoThis", "\\("],
		["barrel_auto", "viaStrict", "\\("],
		["barrel_loose", "fromAutoThis", "\\("],
		["default_of_import", "default", "\\("],
		["cjs_loose", "cjsThis", "\\("],
		["cjs_auto", "cjsAuto", "\\("]
	]) {
		expect(source).toMatch(wrapped(module, name, open));
		expect(source).not.toMatch(bare(module, name, open));
	}
});
