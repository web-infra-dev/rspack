/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should report reason activity for each chunk runtime",
	options(context) {
		return {
			context: context.getSource(),
			mode: "production",
			devtool: false,
			entry: {
				a: "./fixtures/reason-active-runtime/a",
				b: "./fixtures/reason-active-runtime/b"
			},
			optimization: {
				chunkIds: "named",
				concatenateModules: false,
				innerGraph: true,
				usedExports: true,
				splitChunks: false,
				minimize: false
			}
		};
	},
	check(stats) {
		const options = {
			all: false,
			chunks: true,
			chunkModules: true,
			reasons: true,
			ids: true,
			dependentModules: true,
			orphanModules: true
		};
		const checkReasons = json => {
			for (const [id, expected] of [
				["a", { 2: true, 3: false }],
				["b", { 2: false, 3: true }]
			]) {
				const chunk = json.chunks.find(chunk => chunk.id === id);
				expect(chunk.runtime).toEqual([id]);
				const target = chunk.modules.find(module =>
					module.identifier?.endsWith("target.js")
				);
				const activity = Object.fromEntries(
					target.reasons
						.filter(reason => reason.type === "esm import specifier")
						.map(reason => [reason.loc.split(":")[0], reason.active])
				);
				expect(activity).toEqual(expected);
			}
		};
		const fastJson = stats.toJson(options);
		checkReasons(fastJson);
		checkReasons(stats.toJson({ ...options, modules: true }));
		const limitedOptions = { ...options, reasonsSpace: 2, ids: false };
		const limitedJson = stats.toJson(limitedOptions);
		stats.compilation.hooks.statsFactory.intercept({ call() {} });
		const hookedJson = stats.toJson(options);
		checkReasons(hookedJson);
		expect(fastJson).toStrictEqual(hookedJson);
		expect(limitedJson).toStrictEqual(stats.toJson(limitedOptions));
	}
};
