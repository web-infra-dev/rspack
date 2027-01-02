export default {
	validate({ stats }) {
		const source = stats.flatMap(stat => stat.compilation.getAssets())
			.map(asset => asset.source.source().toString())
			.join("\n");
		expect(source).not.toContain("UNUSED_EXPORT");
	},
};
