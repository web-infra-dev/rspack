/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should preserve the query and location in side effects bailouts",
	options(context) {
		return {
			context: context.getSource(),
			mode: "production",
			entry: "./fixtures/abc-query.js?entry",
			optimization: { concatenateModules: false, minimize: false }
		};
	},
	check(stats) {
		const read = optimizationBailout => stats.toJson({
			all: false, modules: true, optimizationBailout
		}).modules.find(m => m.name === "./fixtures/abc-query.js?entry");

		expect(read(false).optimizationBailout).toBeUndefined();
		const expected = [
			"Statement with side_effects in source code at ./fixtures/abc-query.js?entry:1:13-20"
		];
		expect(read(true).optimizationBailout).toEqual(expected);
		expect(read(true).optimizationBailout).toEqual(expected);
	}
};
