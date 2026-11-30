const shared = "data:text/javascript,export default true";
const entry = "data:text/javascript," + encodeURIComponent([
	"",
	`import(/* webpackChunkName: "shared" */ "${shared}");`,
	...Array(7).fill(""),
	`import(/* webpackChunkName: "shared" */ "${shared}");`
].join("\n"));

/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should preserve factory sort order in default stats JSON",
	options(context) {
		return {
			context: context.getSource(),
			mode: "development",
			devtool: false,
			entry: {
				"\uE000": entry,
				"\u{10000}": "data:text/javascript,console.log(1)"
			},
			output: { filename: "[id].js" },
			optimization: {
				chunkIds: "named",
				concatenateModules: false,
				minimize: false
			}
		};
	},
	check(stats) {
		const options = {
			all: false,
			ids: true,
			chunks: true,
			chunkOrigins: true,
			modules: true,
			cachedModules: true,
			runtimeModules: true,
			orphanModules: true,
			dependentModules: true,
			depth: true,
			modulesSort: false
		};
		const json = stats.toJson(options);
		expect(json.chunks.map(chunk => chunk.id)).toEqual([
			"shared",
			"\u{10000}",
			"\uE000"
		]);
		const originLines = json.chunks[0].origins.map(origin =>
			origin.loc.split(":")[0]
		);
		expect(originLines).toEqual(["10", "2"]);
		expect(json.modules[0].depth).toBe(0);

		let calls = 0;
		stats.compilation.hooks.statsFactory.intercept({
			call() {
				calls++;
			}
		});
		expect(JSON.stringify(stats.toJson(options))).toBe(JSON.stringify(json));
		expect(calls).toBe(1);
	}
};
