/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should preserve ESM library bailout logs across Stats reads",
	options(context) {
		return {
			context: context.getSource("./statsOutputCases/scope-hoisting-bailouts"),
			mode: "production",
			entry: "./cjs.js",
			output: { module: true, library: { type: "modern-module" } }
		};
	},
	check(stats) {
		const plugin = "rspack.EsmLibraryPlugin";
		const read = loggingDebug => stats.toJson({
			all: false, logging: "warn", loggingDebug
		}).logging[plugin]?.entries.filter(e => e.type === "debug").map(e => e.message) ?? [];

		expect(read([])).toEqual([]);
		const debug = [/EsmLibraryPlugin/];
		const messages = read(debug);
		expect(messages).toEqual([
			expect.stringMatching(/cjs\.js has bailout reason: Module is not an ECMAScript module$/),
			expect.stringMatching(/ref-from-cjs\.js is referenced by non esm dependency$/)
		]);
		expect(read(debug)).toEqual(messages);
	}
};
