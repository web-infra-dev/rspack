/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should explain chunk mismatches for each concatenation root",
	options(context) {
		return {
			context: context.getSource("./fixtures/esm"),
			mode: "production",
			entry: {
				z: ["./abc?route-z", "./abc?moved-z"],
				a: ["./abc?route-a", "./abc?moved-a"]
			},
			optimization: {
				inlineExports: false,
				minimize: false,
				runtimeChunk: "single",
				splitChunks: {
					chunks: "all",
					cacheGroups: {
						shared: { test: m => m.identifier().includes("?moved-"), name: "shared", enforce: true }
					}
				}
			}
		};
	},
	check(stats) {
		const read = () => stats.toJson({ all: false, modules: true, optimizationBailout: true }).modules;
		const modules = read();
		expect(read()).toEqual(modules);
		const leaf = modules.find(m => m.name === "./a.js");
		const prefix = `ModuleConcatenation bailout: Cannot concat with ${leaf.identifier}: Module ./a.js`;
		const reasons = query => modules.find(m => m.name === `./abc.js?${query}`).optimizationBailout;
		for (const [root, other] of [["a", "z"], ["z", "a"]]) {
			expect(reasons(`route-${root}`)).toContain(
				`${prefix} is referenced from different chunks by these modules: ./abc.js?moved-a, ./abc.js?moved-z, ./abc.js?route-${other}`
			);
			expect(reasons(`moved-${root}`)).toContain(
				`${prefix} is not in the same chunk(s) (expected in chunk(s) shared, module is in chunk(s) a, z)`
			);
		}
	}
};
