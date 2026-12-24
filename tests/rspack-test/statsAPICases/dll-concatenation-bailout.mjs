import { DllPlugin } from "@rspack/core";
import { createFsFromVolume, Volume } from "memfs";

/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should include the module identifier and DLL plugin in concatenation bailouts",
	options(context) {
		return {
			context: context.getSource("./statsOutputCases/scope-hoisting-bailouts"),
			mode: "production",
			entry: "./ref-from-cjs.js",
			plugins: [new DllPlugin({
				entryOnly: false,
				path: context.getSource("./js/statsAPI/dll-concatenation-bailout/manifest.json")
			})]
		};
	},
	compiler(_context, compiler) {
		compiler.intermediateFileSystem = createFsFromVolume(new Volume());
	},
	check(stats) {
		const { modules } = stats.toJson({
			all: false, modules: true, optimizationBailout: true
		});
		const mod = modules.find(m => m.name === "./ref-from-cjs.js");
		expect(mod.optimizationBailout).toContain(
			`ModuleConcatenation bailout: Module uses Module ${mod.identifier} is referenced by DllPlugin`
		);
	}
};
