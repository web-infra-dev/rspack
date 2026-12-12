/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should look not bad for default stats toString",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/abc"
		};
	},
	async check(stats) {
		expect(stats?.toString({
			assets: true,
			modules: true,
			timings: false,
			version: false
		}))
			.toMatchInlineSnapshot(`
				asset main.js 317 bytes [emitted] (name: main)
				./fixtures/abc.js 83 bytes [built] [code generated]
				./fixtures/a.js 55 bytes [built] [code generated]
				./fixtures/b.js 94 bytes [built] [code generated]
				./fixtures/c.js 72 bytes [built] [code generated]
				Rspack compiled successfully
			`);

		stats.compilation.hooks.statsPrinter.tap("EnableAssetsLater", (_printer, options) => {
			options.assets = true;
		});
		expect(stats.toString({ all: false, assets: false, cachedAssets: true })).toBe("");

		const detailedOptions = {
			all: true,
			builtAt: false,
			loggingTrace: false,
			timings: false,
			version: false
		};
		const defaultOutput = stats.toString(detailedOptions);
		const { compilation } = stats;
		let factoryCalls = 0;
		compilation.hooks.statsFactory.tap("CompareStatsFactories", () => {
			factoryCalls++;
		});
		let factoryReads = 0;
		const createStatsFactory = compilation.createStatsFactory;
		Object.defineProperty(compilation, "createStatsFactory", {
			get() {
				factoryReads++;
				return createStatsFactory;
			}
		});
		expect(stats.toString(detailedOptions)).toBe(defaultOutput);
		expect(factoryCalls).toBe(1);
		expect(factoryReads).toBe(1);
	}
};
