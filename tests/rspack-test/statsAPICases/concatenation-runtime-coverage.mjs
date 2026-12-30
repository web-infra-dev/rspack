/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should keep guarded and required modules separate in the shared chunk",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/cycle-initialization"),
			mode: "production",
			entry: { a: "./a", b: "./b" },
			resolve: { alias: { "./price$": "./mixed.js" } },
			optimization: {
				minimize: false,
				chunkIds: "named",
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
		const { modules } = stats.toJson({ all: false, modules: true, ids: true });
		for (const name of ["./mixed.js", "./tax.js"]) {
			expect(modules.find(m => m.name === name).chunks).toEqual(["shared"]);
		}
	}
};
