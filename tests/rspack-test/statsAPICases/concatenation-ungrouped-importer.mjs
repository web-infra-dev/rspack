/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should keep all three factories reachable through a mixed importer",
	options(context) {
		return {
			context: context.getSource("./configCases/concatenate-modules/independent-entry-copies"),
			mode: "production",
			// The entry imports both counter and step, and requires mid -> step -> counter.
			entry: "./mixed-imports",
			optimization: { minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const { modules } = stats.toJson({ all: false, modules: true, ids: true });
		const entry = modules.find(m => m.name === "./mixed-imports.js");
		for (const name of ["./mid.js", "./step.js", "./counter.js"]) {
			expect(modules.find(m => m.name === name).chunks).toEqual(entry.chunks);
		}
	}
};
