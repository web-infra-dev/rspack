/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: 'should group missing and "undefined" layers under the first layer value',
	options(context) {
		return {
			context: context.getSource(),
			entry: {
				main: "./fixtures/a",
				named: { import: "./fixtures/b", layer: "undefined" },
				other: { import: ["./fixtures/a", "./fixtures/b"], layer: "other" }
			}
		};
	},
	check(stats) {
		const { modules } = stats.toJson({
			all: false,
			modules: true,
			groupModulesByLayer: true
		});
		expect(modules.map(m => m.layer)).toEqual([undefined, "other"]);
	}
};
