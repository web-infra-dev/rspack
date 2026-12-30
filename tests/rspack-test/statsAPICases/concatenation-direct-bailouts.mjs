/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should explain active direct imports once per target on demand",
	options(context) {
		return {
			context: context.getSource("./statsOutputCases/scope-hoisting-bailouts"),
			mode: "production",
			entry: { main: "./direct-imports", other: "./eval?unused" },
			module: { rules: [{ resourceQuery: /unused/, sideEffects: false }] },
		};
	},
	check(stats) {
		const read = optimizationBailout =>
			stats.toJson({ all: false, modules: true, optimizationBailout }).modules;

		expect(read(false).every(m => m.optimizationBailout === undefined)).toBe(true);
		const modules = read(true);
		const find = name => modules.find(m => m.name === name);
		const prefix = "ModuleConcatenation bailout: Cannot concat with ";
		expect(find("./eval.js?unused").optimizationBailout).toContain(
			"ModuleConcatenation bailout: Module uses eval()"
		);
		// Ignore require(), import() and the inactive side-effect import.
		const messages = find("./direct-imports.js").optimizationBailout;
		expect(messages.filter(m => m.startsWith(prefix))).toEqual([
			`${prefix}${find("./cjs.js").identifier}: Module is not an ECMAScript module`,
			`${prefix}${find("./module-loaded.js").identifier}: Module uses module.loaded`,
		]);
		expect(read(true)).toEqual(modules);
	},
};
