/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should group assets using their paths without query strings",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/a"
		};
	},
	check(stats) {
		const { compilation } = stats;
		const { RawSource } = compilation.compiler.webpack.sources;
		const names = [
			"asset.txt?dir=/query-only/first",
			"asset.txt?dir=/query-only/second",
			"public/first.txt?dir=/ignored/",
			"public/second.txt?dir=/ignored/"
		];
		for (const name of names) {
			compilation.emitAsset(name, new RawSource(name));
		}

		const { assets } = stats.toJson({
			all: false,
			assets: true,
			assetsSpace: Infinity,
			cachedAssets: true,
			groupAssetsByPath: true
		});
		const groupNames = [];
		const assetNames = [];
		function visit(items) {
			for (const item of items) {
				if (item.children) {
					groupNames.push(item.name);
					visit(item.children);
				} else {
					assetNames.push(item.name);
				}
			}
		}
		visit(assets);
		expect(groupNames).toContain("public/");
		expect(groupNames.every(name => !name.includes("?"))).toBe(true);
		expect(assetNames).toEqual(expect.arrayContaining(names));
	}
};
