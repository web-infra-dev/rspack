import path from "node:path";

/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should explain a bailout through an already concatenated importer",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/independent-entry-copies"),
			mode: "production",
			// step?entry -> counter, import-mid -> mid -> step -> counter.
			entry: ["./step?entry", "./import-mid"],
			optimization: { usedExports: false, minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({ all: false, modules: true, optimizationBailout: true });
		const entry = modules.find(m => m.name === "./step.js?entry");
		const counter = modules.find(m => m.name === "./counter.js");
		expect(entry.optimizationBailout).toContain(
			`ModuleConcatenation bailout: Cannot concat with ${counter.identifier} because of ${path.join(stats.compilation.compiler.context, "import-mid.js")}: Module is an entry point`
		);
	}
};
