/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should keep cross-chunk imports in their original chunks",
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
				chunkIds: "named",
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
		const { modules } = stats.toJson({ all: false, modules: true, ids: true });
		const chunks = name => modules.find(m => m.name === name).chunks;
		for (const route of ["a", "z"]) {
			expect(chunks(`./abc.js?route-${route}`)).toEqual([route]);
			expect(chunks(`./abc.js?moved-${route}`)).toEqual(["shared"]);
		}
		expect(chunks("./a.js")).toEqual(["a", "z"]);
	}
};
