it("should preserve codeFilter, parallel, and options for ??ident inline requests", () => {
	expect(require("!!./transform-loader.mjs??shared-js!./marked-a.js")).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(require("!!./transform-loader.mjs??shared-js!./plain.js")).toEqual({
		original: "plain"
	});
	expect(require("!!./transform-loader.mjs??regexp-filter!./marked-a.js")).toEqual({
		value: "regexp-hit",
		parallel: true
	});
	expect(require("!!./transform-loader.mjs??regexp-filter!./plain.js")).toEqual({
		original: "plain"
	});
	expect(require("!!builtin:swc-loader??shared-swc!./shared.ts").default).toBe(42);
	expect(
		require("!!aliased-transform-loader??alias-meta-only!./marked-a.js")
	).toEqual({
		parallel: false
	});
	expect(
		require("!!aliased-transform-loader??alias-meta-only!./plain.js")
	).toEqual({
		original: "plain"
	});
});

it("should resolve metadata and builtin options for rule-level ??ident consumers", () => {
	expect(require("./marked-a.js?rule-shared-js")).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(require("./plain.js?rule-shared-js")).toEqual({
		original: "plain"
	});
	expect(require("./marked-b.js?rule-shared-override")).toEqual({
		value: "shared-js-hit",
		parallel: false
	});
	expect(require("./marked-a.js?rule-shared-override")).toEqual({
		original: "marked-a"
	});
	expect(require("./shared.ts?rule-shared-swc").default).toBe(42);
	expect(require("./marked-a.js?func-consumer-js")).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(require("./plain.js?func-consumer-js")).toEqual({
		original: "plain"
	});
	expect(require("./shared.ts?func-consumer-swc").default).toBe(42);
	expect(require("./plain.js?dup-ident-unfiltered")).toEqual({
		value: "dup-later",
		parallel: false
	});
	expect(require("./marked-a.js?dup-ident-filtered")).toEqual({
		value: "dup-later",
		parallel: true
	});
	expect(require("./plain.js?dup-ident-filtered")).toEqual({
		original: "plain"
	});
});

it("should preserve alias query options when rule attaches metadata", () => {
	expect(require("./marked-a.js?alias-filter")).toEqual({
		value: "from-alias",
		parallel: false
	});
	expect(require("./plain.js?alias-filter")).toEqual({
		original: "plain"
	});
	expect(require("./marked-a.js?alias-override")).toEqual({
		value: "from-options",
		parallel: false
	});
});

it("should preserve options, codeFilter, and parallel across importModule and CssExtractRspackPlugin", () => {
	expect(require("./marked-a.js?pitch")).toEqual({
		value: "pitched-hit",
		parallel: true
	});
	expect(require("./plain.js?pitch")).toEqual({
		original: "plain"
	});

	require("./extract-hit.extract-js.css");
	require("./extract-miss.extract-js.css");
	require("./extract-builtin-hit.extract-builtin.css");
	require("./extract-builtin-miss.extract-builtin.css");

	const fs = require("node:fs");
	const path = require("node:path");
	const extractedCss = fs.readFileSync(
		path.resolve(__dirname, "./extracted.css"),
		"utf-8"
	);

	expect(extractedCss).toContain("color: crimson;");
	expect(extractedCss).toContain("color: TOKEN;");
	expect(extractedCss.match(/--parallel:\s*true/g)).toHaveLength(1);
	expect(extractedCss).toContain(".builtin-hit .child");
	expect(extractedCss).not.toContain(".builtin-miss .child");
	expect(extractedCss).toContain("& .child");
});

it("should handle functional Rule.use metadata variants, pitch parallel, and dynamic redefinitions", () => {
	expect(require("./marked-a.js?func-shared=options")).toEqual({
		value: "from-func-options",
		parallel: false
	});
	expect(require("./marked-a.js?func-shared=meta")).toEqual({
		parallel: false
	});
	expect(require("./plain.js?func-shared=meta")).toEqual({
		original: "plain"
	});
	expect(require("./plain.js?func-pitch")).toEqual({
		value: "func-pitched-path",
		parallel: true
	});
	expect(require("./plain.js?func-pitch-parallel")).toEqual({
		value: "func-pitched-explicit",
		parallel: true
	});
	expect(require("./plain.js?func-pitch-sync")).toEqual({
		value: "func-pitched-sync",
		parallel: false
	});
	expect(require("./plain.js?func-redef")).toEqual({
		value: "func-redef-clear",
		parallel: false
	});
	expect(require("./plain.js?func-redef-pitch-clear")).toEqual({
		value: "func-redef-clear",
		parallel: false
	});
	expect(require("./marked-b.js?func-redef-pitch-override")).toEqual({
		value: "func-redef-override",
		parallel: false
	});
	expect(require("./marked-a.js?func-redef-pitch-override")).toEqual({
		original: "marked-a"
	});
});
