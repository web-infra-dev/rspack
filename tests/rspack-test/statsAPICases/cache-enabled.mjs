import { Stats } from "@rspack/core";

/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should report code generation cache hits on rebuild",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/abc",
			cache: true
		};
	},
	async build(context, compiler) {
		await new Promise((resolve, reject) => {
			compiler.run(err => {
				if (err) {
					return reject(err);
				}
				resolve();
			});
		});
		await new Promise((resolve, reject) => {
			compiler.__internal__rebuild(
				new Set([context.getSource("./fixtures/a")]),
				new Set(),
				err => {
					if (err) {
						return reject(err);
					}
					resolve();
				}
			);
		});
	},
	async check(_, compiler) {
		const { cacheInfo } = new Stats(compiler._lastCompilation).toJson({
			all: false,
			cacheInfo: true
		});
		// The initial build and the direct rebuild share one set of counters.
		expect(cacheInfo["|Compilation/codeGeneration"]).toEqual({
			hits: 4,
			misses: 4,
			reused: 4,
			stores: 4
		});
	}
};
