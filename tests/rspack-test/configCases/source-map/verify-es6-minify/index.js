const checkMap = require("@rspack/test-tools/helper/util/checkSourceMap").default;

try {
	require("./a.js");
} catch (e) {
	// ignore
}

it("verify es6 (esmodule) minify bundle source map", async () => {
	const fs = require("fs");
	const source = fs.readFileSync(__filename + ".map", "utf-8");
	const map = JSON.parse(source);
	let sourceUrl = source => `webpack:///${source}`;
	let runtimeSource = name => sourceUrl(`webpack/runtime/${name}`);
	let bootstrapSource = sourceUrl("webpack/bootstrap");
	if (globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK) {
		sourceUrl = source => `rspack:///${source}`;
		runtimeSource = name => sourceUrl(`rspack/runtime/${name}`);
		bootstrapSource = sourceUrl("rspack/bootstrap");
	}
	expect(map.sources.sort()).toEqual([
		sourceUrl(`../../../../../packages/rspack-test-tools/dist/helper/util/checkSourceMap.cjs`),
		sourceUrl("./a.js"),
		sourceUrl("./b-dir/b.js"),
		sourceUrl("./b-dir/c-dir/c.js"),
		sourceUrl("./index.js"),
		bootstrapSource,
		runtimeSource("define_property_getters"),
		runtimeSource("has_own_property"),
		runtimeSource("make_namespace_object"),
	].sort());
	expect(map.file).toEqual("bundle0.js");
	const out = fs.readFileSync(__filename, "utf-8");
	expect(
		await checkMap(out, source, {
			// The literal maps to the start of its input segment. Check both
			// directions using the literal in the output and that anchor in the source.
			['("*a2*"']: { inSource: sourceUrl("a.js"), outId: '"*a2*"' },
			['("*b2*"']: { inSource: sourceUrl("b-dir/b.js"), outId: '"*b2*"' },
			['\tthrow new Error("*c2*"']: { inSource: sourceUrl("b-dir/c-dir/c.js"), outId: '"*c2*"' }
		})
	).toBe(true);
});
