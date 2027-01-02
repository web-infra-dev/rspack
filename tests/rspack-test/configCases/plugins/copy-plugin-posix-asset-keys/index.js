const fs = require("node:fs");
const path = require("node:path");

it("should emit copied assets with POSIX keys", () => {
	const assetNames = __STATS__.assets.map(({ name }) => name);
	expect(assetNames).toEqual(
		expect.arrayContaining([
			"assets.v1/glob/nested/one.txt",
			"assets.v1/simple-template/simple.txt",
			"assets.v1/template/deep/two.txt",
			"callback.v1/simple.txt",
			path.sep === "/" ? "forward.v1/simple.txt" : "forward.v1",
			"explicit.v1",
			"template/simple.v1",
			"copied/assets/glob/nested/one.txt",
			"template/simple.txt",
			"template/deep/two.txt"
		])
	);
	for (const name of assetNames) {
		expect(name).not.toMatch(/^\.\.\//);
		expect(name).not.toContain("\\");
	}

	expect(
		fs
			.readFileSync(
				path.join(
					__STATS__.outputPath,
					"copied/assets/glob/nested/one.txt"
				),
				"utf-8"
			)
			.trim()
	).toBe("ordinary");
	expect(
		fs
			.readFileSync(
				path.join(__STATS__.outputPath, "template/simple.txt"),
				"utf-8"
			)
			.trim()
	).toBe("simple-template");
	expect(
		fs
			.readFileSync(
				path.join(__STATS__.outputPath, "template/deep/two.txt"),
				"utf-8"
			)
			.trim()
	).toBe("template");
});
