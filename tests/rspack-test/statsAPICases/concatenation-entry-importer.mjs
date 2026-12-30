/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should retain the entry bailout on the nested root of a concatenated group",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/independent-entry-copies"),
			mode: "production",
			// step?entry -> counter, import-mid -> mid -> step -> counter.
			entry: ["./step?entry", "./import-mid"],
			optimization: { usedExports: false, minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({
			all: false, modules: true, nestedModules: true, orphanModules: true, optimizationBailout: true
		});
		const group = modules.find(m => m.name === "./import-mid.js + 2 modules");
		const root = group.modules.find(m => m.name === "./import-mid.js");
		expect(root.optimizationBailout).toContain("ModuleConcatenation bailout: Module is an entry point");
		expect(modules.find(m => m.name === "./counter.js").orphan).toBe(false);
	}
};
