import { Stats } from "@rspack/core";

/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should report no cache activity when cache is disabled",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/abc",
			cache: false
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
		expect(cacheInfo).toBeUndefined();
	}
};
