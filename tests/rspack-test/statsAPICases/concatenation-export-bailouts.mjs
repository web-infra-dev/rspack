/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should preserve export details in deferred concatenation bailouts",
	options(context) {
		return {
			context: context.getSource("./statsOutputCases/side-effects-optimization"),
			mode: "production",
			entry: "./index",
			optimization: { minimize: false }
		};
	},
	check(stats) {
		const read = optimizationBailout => stats.toJson({
			all: false, modules: true, optimizationBailout
		}).modules;
		expect(read(false).every(m => m.optimizationBailout === undefined)).toBe(true);

		const modules = read(true);
		const entry = modules.find(m => m.name === "./index.js");
		const reexport = modules.find(m => m.name === "./node_modules/big-module/index.js");
		const dynamic = modules.find(m => m.name === "./node_modules/big-module/a.js");
		const leaf = modules.find(m => m.name === "./node_modules/module-with-export/index.js");
		const reason = "Reexports in this module do not have a static target (huh : used in main)";
		expect(reexport.optimizationBailout).toContain(`ModuleConcatenation bailout: ${reason}`);
		expect(entry.optimizationBailout).toContain(
			`ModuleConcatenation bailout: Cannot concat with ${reexport.identifier}: ${reason}`
		);
		expect(entry.optimizationBailout).toContain(
			`ModuleConcatenation bailout: Cannot concat with ${leaf.identifier} because of ${reexport.identifier}: ${reason}`
		);
		expect(dynamic.optimizationBailout).toContain(
			"ModuleConcatenation bailout: List of module exports is dynamic (huh : maybe provided (runtime-defined) and used in main)"
		);
		expect(read(true)).toEqual(modules);
	}
};
