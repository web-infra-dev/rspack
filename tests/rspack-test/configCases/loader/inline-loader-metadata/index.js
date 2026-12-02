it("should preserve codeFilter and parallel metadata for ??ident inline requests", () => {
	expect(require("!!./transform-loader.mjs??string-filter!./str-hit.js")).toEqual({
		value: "string-hit",
		parallel: true
	});
	expect(require("!!./transform-loader.mjs??string-filter!./str-miss.js")).toEqual({
		original: "str-miss"
	});
	expect(require("!!./transform-loader.mjs??regexp-filter!./reg-hit.js")).toEqual({
		value: "regexp-hit",
		parallel: true
	});
	expect(require("!!./transform-loader.mjs??regexp-filter!./reg-miss.js")).toEqual({
		original: "reg-miss"
	});
});

it("should preserve codeFilter and parallel metadata across importModule remainingRequest", () => {
	expect(require("./pitch-hit.virtual.js")).toEqual({
		value: "pitched-hit",
		parallel: true
	});
	expect(require("./pitch-miss.virtual.js")).toEqual({
		original: "pitch-miss"
	});
});

it("should preserve alias query options when rule attaches metadata-only ident", () => {
	expect(require("./alias-hit.alias-filter.js")).toEqual({
		value: "from-alias",
		parallel: false
	});
	expect(require("./alias-miss.alias-filter.js")).toEqual({
		original: "alias-miss"
	});
	expect(require("./alias-cache.alias-cache.js")).toEqual({
		value: "from-alias",
		parallel: false
	});
	expect(require("./alias-override.alias-override.js")).toEqual({
		value: "from-options",
		parallel: false
	});
});

it("should apply metadata and override alias query for explicit ??ident inline requests", () => {
	expect(
		require("!!aliased-transform-loader??alias-meta-only!./alias-inline-hit.js")
	).toEqual({
		parallel: false
	});
	expect(
		require("!!aliased-transform-loader??alias-meta-only!./alias-inline-miss.js")
	).toEqual({
		original: "alias-inline-miss"
	});
});

it("should keep functional Rule.use object-options and optionless metadata variants distinct", () => {
	expect(require("./func-issuer-options.js")).toEqual({
		value: "from-func-options",
		parallel: false
	});
	expect(require("./func-issuer-meta-only.js")).toEqual({
		parallel: false
	});
	expect(require("./miss.func-shared.js")).toEqual({
		original: "func-miss"
	});
});

it("should preserve options, codeFilter, and parallel across CssExtractRspackPlugin inline requests", () => {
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

it("should preserve loader references when later static rules consume bare ??ident", () => {
	expect(
		require("!!builtin:swc-loader??shared-swc!./swc-shared.ts").default
	).toBe(42);
	expect(
		require("!!./transform-loader.mjs??shared-js!./shared-js-hit.js")
	).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(
		require("!!./transform-loader.mjs??shared-js!./shared-js-miss.js")
	).toEqual({
		original: "shared-js-miss"
	});
});

it("should preserve parallel metadata for functional Rule.use across importModule remainingRequest", () => {
	expect(require("./path-ident.func-pitch.js")).toEqual({
		value: "func-pitched-path",
		parallel: true
	});
	expect(require("./parallel.func-pitch-ident.js")).toEqual({
		value: "func-pitched-explicit",
		parallel: true
	});
	expect(require("./sync.func-pitch-ident.js")).toEqual({
		value: "func-pitched-sync",
		parallel: false
	});
});

it("should resolve metadata and builtin options for rule-level ??ident consumers", () => {
	expect(require("./rule-shared-hit.rule-shared-js.js")).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(require("./rule-shared-miss.rule-shared-js.js")).toEqual({
		original: "rule-shared-miss"
	});
	expect(require("./rule-override-hit.rule-shared-override.js")).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(require("./rule-override-miss.rule-shared-override.js")).toEqual({
		original: "rule-override-miss"
	});
	expect(require("./rule-shared.rule-shared-swc.ts").default).toBe(42);
});

it("should resolve ??ident references in functional Rule.use without leaking static metadata onto redefinitions", () => {
	expect(require("./func-consumer-hit.func-consumer-js.js")).toEqual({
		value: "shared-js-hit",
		parallel: true
	});
	expect(require("./func-consumer-miss.func-consumer-js.js")).toEqual({
		original: "func-consumer-miss"
	});
	expect(require("./func-consumer.func-consumer-swc.ts").default).toBe(42);
	expect(require("./func-redef.func-redef.js")).toEqual({
		value: "func-redef",
		parallel: false
	});
});
