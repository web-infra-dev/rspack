/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should trace an ungrouped importer back to the blocking require",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/independent-entry-copies"),
			mode: "production",
			// The entry imports both counter and step, and requires mid -> step -> counter.
			entry: "./mixed-imports",
			optimization: { minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({ all: false, modules: true, optimizationBailout: true });
		const entry = modules.find(m => m.name === "./mixed-imports.js");
		expect(entry.optimizationBailout).toContainEqual(
			expect.stringContaining("counter.js: Module ./mid.js is referenced from these modules with unsupported syntax: ./mixed-imports.js (referenced with cjs require)")
		);
	}
};
