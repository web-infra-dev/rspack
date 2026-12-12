export default {
	noTests: true,
	validate({ stats }) {
		const source = stats
			.flatMap(stat => stat.compilation.getAssets())
			.map(asset => asset.source.source().toString())
			.join("\n");
		expect(source).toContain('"x" in 1');
	},
};
