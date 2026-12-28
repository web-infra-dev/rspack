/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should keep the minimum depth when an entry is also a shared dependency",
	options(context) {
		return {
			context: context.getSource(),
			entry: ["./fixtures/abc", "./fixtures/a"]
		};
	},
	async check(stats) {
		// abc requires a directly and through c. Both paths start after the entry roots.
		const { modules } = stats.toJson({ all: false, modules: true, depth: true });
		expect(Object.fromEntries(modules.map(m => [m.name, m.depth]))).toMatchObject({
			"./fixtures/abc.js": 0,
			"./fixtures/a.js": 0,
			"./fixtures/b.js": 1,
			"./fixtures/c.js": 1
		});
	}
};
