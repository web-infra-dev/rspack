/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should report an imported entry's own bailout even when it has a later warning",
	options(context) {
		return {
			context: context.getSource("./statsOutputCases/scope-hoisting-bailouts"),
			mode: "production",
			entry: { outer: "./concatenated.js", inner: "./concatenated1.js" },
			externals: { "./concatenated2": "amd external" }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({
			all: false, modules: true, optimizationBailout: true
		});
		const outer = modules.find(m => m.name === "./concatenated.js");
		const inner = modules.find(m => m.name === "./concatenated1.js");
		const external = modules.find(m => m.moduleType === "javascript/dynamic");
		const prefix = "ModuleConcatenation bailout: ";
		const reason = "amd externals can't be concatenated";
		expect(external.optimizationBailout).toContain(prefix + reason);
		expect(inner.optimizationBailout).toEqual([
			prefix + "Module is an entry point",
			prefix + `Cannot concat with ${external.identifier}: ${reason}`
		]);
		expect(outer.optimizationBailout).toContain(
			prefix + `Cannot concat with ${inner.identifier}: Module is an entry point`
		);
	}
};
