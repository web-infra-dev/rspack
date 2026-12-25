/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should explain unsupported syntax at an importer's group root",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/independent-entry-copies"),
			mode: "production",
			// step?entry -> counter, require-mid -> mid -> step -> counter.
			entry: ["./step?entry", "./require-mid"],
			optimization: { usedExports: false, minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({ all: false, modules: true, optimizationBailout: true });
		const entry = modules.find(m => m.name === "./step.js?entry");
		expect(entry.optimizationBailout).toContainEqual(
			expect.stringContaining("Module ./mid.js is referenced from these modules with unsupported syntax: ./require-mid.js (referenced with cjs require)")
		);
	}
};
