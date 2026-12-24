/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should report require even with a guarded use of the same import",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/topological-cycle-initialization"),
			mode: "production",
			entry: { a: "./a", b: "./b" },
			resolve: { alias: { "./price$": "./mixed.js" } },
			optimization: {
				minimize: false,
				splitChunks: {
					chunks: "all",
					cacheGroups: {
						shared: { name: "shared", test: /[\\/](mixed|tax)\.js$/, enforce: true }
					}
				}
			}
		};
	},
	check(stats) {
		const { modules } = stats.toJson({ all: false, modules: true, optimizationBailout: true });
		const price = modules.find(m => m.name === "./mixed.js");
		expect(price.optimizationBailout).toContainEqual(
			expect.stringContaining("Module ./tax.js is referenced from these modules with unsupported syntax: ./mixed.js (referenced with cjs full require)")
		);
	}
};
