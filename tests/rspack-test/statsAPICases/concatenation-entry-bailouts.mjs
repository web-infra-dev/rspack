/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should report entry and external bailouts on their own modules",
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
		const external = modules.find(m => m.moduleType === "javascript/dynamic");
		expect(external.optimizationBailout).toContain(
			"ModuleConcatenation bailout: amd externals can't be concatenated"
		);
		for (const name of ["./concatenated.js", "./concatenated1.js"]) {
			expect(modules.find(m => m.name === name).optimizationBailout).toEqual([
				"ModuleConcatenation bailout: Module is an entry point"
			]);
		}
	}
};
