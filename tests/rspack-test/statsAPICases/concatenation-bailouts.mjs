/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should report only local concatenation bailouts across runtimes",
	options(context) {
		return {
			context: context.getSource("./fixtures/esm"),
			mode: "production",
			entry: { a: "./shared-importer?a", b: "./shared-importer?b" },
			optimization: { inlineExports: false, minimize: false, splitChunks: false }
		};
	},
	check(stats) {
		const read = optimizationBailout => stats.toJson({
			all: false, modules: true, optimizationBailout
		}).modules;
		expect(read(false).every(m => m.optimizationBailout === undefined)).toBe(true);
		const modules = read(true);
		expect(read(true)).toEqual(modules);

		// Both entries require abc. Its incoming edges are not reported on the entries.
		for (const name of ["./shared-importer.js?a", "./shared-importer.js?b"]) {
			const entry = modules.find(m => m.name === name);
			const reasons = entry.optimizationBailout.filter(message =>
				message.startsWith("ModuleConcatenation bailout:")
			);
			expect(reasons).toEqual([
				"ModuleConcatenation bailout: Module is an entry point"
			]);
		}
	}
};
