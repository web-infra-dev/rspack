import { experiments } from "@rspack/core";

/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should preserve chunk roots after extracting most modules",
	options(context) {
		const shared = Array.from({ length: 64 }, (_, i) => `./fixtures/b.js?${i}`);
		const leaves = Array.from({ length: 12 }, (_, i) => `./fixtures/a.js?${i}`);
		return {
			context: context.getSource(),
			mode: "development",
			entry: {
				small: ["./fixtures/c.js", ...shared],
				large: ["./fixtures/c.js", ...leaves, ...shared],
				fanout: ["./fanout.js", ...leaves],
				multiple: ["./fixtures/c.js?1", "./fixtures/c.js?2", ...shared]
			},
			plugins: [
				new experiments.VirtualModulesPlugin({
					"fanout.js": ["./fixtures/a.js", ...shared]
						.map(request => `require("${request}");`)
						.join("\n")
				})
			],
			optimization: {
				splitChunks: {
					chunks: "all",
					cacheGroups: {
						shared: { test: /[\\/]b\.js/, name: "shared", enforce: true }
					}
				}
			}
		};
	},
	check(stats) {
		const { chunks } = stats.toJson({
			all: false,
			chunks: true,
			chunkModules: true,
			dependentModules: true,
			runtimeModules: false,
			chunkModulesSpace: Infinity
		});
		const modules = name => chunks.find(c => c.names.includes(name)).modules;
		const shared = modules("shared");
		expect(shared).toHaveLength(64);
		expect(shared.some(m => m.dependent)).toBe(false);
		// Only a.js is referenced inside each chunk. All other fanout.js targets moved to shared.
		const sizes = { small: 2, large: 14, fanout: 14, multiple: 3 };
		for (const [name, count] of Object.entries(sizes)) {
			const members = modules(name);
			expect(members).toHaveLength(count);
			expect(members.filter(m => m.dependent).map(m => m.name)).toEqual([
				"./fixtures/a.js"
			]);
		}
	}
};
