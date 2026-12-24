/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should trace an ungrouped importer back to the blocking require",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/topological-entry-copies"),
			mode: "production",
			// blocked imports both counter and step, and requires mid -> step -> counter.
			entry: "./blocked",
			optimization: { minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({ all: false, modules: true, optimizationBailout: true });
		const entry = modules.find(m => m.name === "./blocked.js");
		expect(entry.optimizationBailout).toContainEqual(
			expect.stringContaining("counter.js: Module ./mid.js is referenced from these modules with unsupported syntax: ./blocked.js (referenced with cjs require)")
		);
	}
};
