/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should keep a shared counter outside the group imported via require",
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
		const { modules } = stats.toJson({
			all: false, modules: true, nestedModules: true, orphanModules: true, optimizationBailout: true
		});
		const importer = modules.find(m => m.name === "./require-mid.js");
		expect(importer.optimizationBailout).toContain(
			"ModuleConcatenation bailout: Module is not an ECMAScript module"
		);
		const group = modules.find(m => m.name === "./mid.js + 1 modules");
		expect(group.modules.map(m => m.name).sort()).toEqual(["./mid.js", "./step.js"]);
		expect(modules.find(m => m.name === "./counter.js").orphan).toBe(false);
	}
};
