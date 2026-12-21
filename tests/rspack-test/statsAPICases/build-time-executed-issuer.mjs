import path from "node:path";

/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should preserve issuers in the compilation and execution graphs",
	options(context) {
		return {
			context: path.join(
				context.getSource(),
				"configCases/loader-import-module/codegen-cache"
			),
			mode: "development",
			entry: "./index.js",
			module: {
				rules: [{ test: /app-proxy\.js$/, loader: "./loader.mjs" }]
			}
		};
	},
	async check(stats) {
		const json = stats.toJson({
			all: false,
			chunks: true,
			chunkModules: true,
			modules: true,
			dependentModules: true,
			orphanModules: true
		});
		const modules = json.modules.filter(module => module.name === "./app.js");
		expect(modules).toHaveLength(2);
		const executed = modules.find(module => module.buildTimeExecuted);
		const bundled = modules.find(module => !module.buildTimeExecuted);
		expect(executed).toBeDefined();
		expect(executed.issuerPath).toBeUndefined();
		expect(bundled?.issuerName).toBe("./index.js");
		expect(bundled.issuerPath.map(issuer => issuer.name)).toEqual(["./index.js"]);

		const chunkModule = json.chunks[0].modules.find(
			module => module.identifier === bundled.identifier
		);
		expect(chunkModule?.buildTimeExecuted).toBe(false);
		expect(chunkModule.issuerPath).toEqual(bundled.issuerPath);
	}
};
