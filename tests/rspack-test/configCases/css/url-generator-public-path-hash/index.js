import "./style.css";

it("should preserve immutable and contenthash asset info from generator.publicPath for CSS-only asset/resource URLs", () => {
	const asset = __STATS__.assets.find(a => a.name === "assets/icon.svg");
	expect(asset).toBeDefined();
	expect(asset.info.sourceFilename).toBe("icon.svg");
	expect(asset.info.immutable).toBe(true);
	expect(asset.info.contenthash).toEqual([
		expect.stringMatching(/^[a-f0-9]{16}$/)
	]);
});
