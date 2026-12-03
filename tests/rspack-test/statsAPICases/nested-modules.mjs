/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should have nested modules",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/esm/abc",
			optimization: {
				concatenateModules: true,
				// Avoid stats info reduced by inlineExports
				inlineExports: false,
			}
		};
	},
	async check(stats) {
		const statsOptions = {
			assets: true,
			modules: true,
			nestedModules: true,
			timings: false,
			builtAt: false,
			version: false
		};
		expect(typeof stats?.hash).toBe("string");
		const statsJson = stats?.toJson(statsOptions);
		const concatedModule = statsJson.modules.find(
			m => m.name === "./fixtures/esm/abc.js + 3 modules"
		);
		expect(concatedModule).toBeTruthy();
		expect(stats?.toString(statsOptions))
			.toMatchInlineSnapshot(`
				asset main.js 384 bytes [emitted] (name: main)
				orphan modules 192 bytes [orphan] 4 modules
				runtime modules 615 bytes 3 modules
				./fixtures/esm/abc.js + 3 modules 192 bytes [code generated]
				  | orphan modules 192 bytes [orphan] 4 modules
				Rspack compiled successfully
			`);

		let normalizedOptions;
		stats.compilation.hooks.statsNormalize.tap("CaptureOptions", options => {
			normalizedOptions = options;
		});
		const grouped = stats.toJson({
			...statsOptions,
			modulesSpace: 3,
			excludeModules(_name, _module, scope) {
				if (scope === "nested") normalizedOptions.groupModulesByType = true;
				return false;
			}
		});
		expect(
			grouped.modules?.some(module => module.type === "javascript modules")
		).toBe(true);
	}
};
