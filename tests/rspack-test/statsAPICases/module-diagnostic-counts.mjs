/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should count diagnostics per module and per stats request",
	options(context) {
		return {
			context: context.getSource(),
			mode: "development",
			entry: "./fixtures/esm/abc",
			module: {
				rules: [
					{
						test: /[\\/]esm[\\/]a\.js$/,
						loader: "./fixtures/errors/emit-error-loader.mjs"
					}
				]
			}
		};
	},
	check(stats) {
		const options = {
			all: false,
			modules: true,
			chunks: true,
			chunkModules: true,
			dependentModules: true,
			reasons: true,
			ids: true
		};
		const checkCounts = (errors, warnings) => {
			const json = stats.toJson(options);
			for (const modules of [json.modules, json.chunks[0].modules]) {
				const find = name =>
					modules.find(m => m.name === "./fixtures/esm/" + name);
				expect(find("a.js")).toMatchObject({
					errors,
					warnings,
					failed: errors > 0
				});
				expect(find("b.js")).toMatchObject({
					errors: 0,
					warnings: 0,
					failed: false
				});
			}
		};
		checkCounts(1, 1);
		stats.compilation.errors = [];
		checkCounts(0, 1);
		stats.compilation.warnings = [];
		checkCounts(0, 0);
	}
};
