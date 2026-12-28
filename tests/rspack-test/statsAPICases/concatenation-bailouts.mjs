/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should keep concatenation bailout reasons separate across runtimes",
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

		// Only the require from the current entry is active in each runtime.
		for (const entry of ["./shared-importer.js?a", "./shared-importer.js?b"]) {
			const messages = modules.find(m => m.name === entry).optimizationBailout
				.filter(message => message.includes("Cannot concat with"));
			const reason = `Module ./abc.js is referenced from these modules with unsupported syntax: ${entry} (referenced with cjs require)`;
			const expected = ["./a.js", "./b.js", "./c.js"].map(leaf => {
				const { identifier } = modules.find(m => m.name === leaf);
				return `ModuleConcatenation bailout: Cannot concat with ${identifier}: ${reason}`;
			});
			expect(messages).toEqual(expected);
		}
	}
};
