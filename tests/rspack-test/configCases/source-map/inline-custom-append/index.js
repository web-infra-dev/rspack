const fs = require("fs");

it("should preserve the inline append template", () => {
	const source = fs.readFileSync(__filename, "utf-8");
	if (__STATS_I__ === 1) {
		expect(source.endsWith("\n// custom comment without a URL")).toBe(true);
		return;
	}

	const matches = source.match(
		/\n\/\/# sourceMappingURL=(\S+)\n\/\/ 重复 (\S+) 末尾$/
	);
	expect(matches).not.toBeNull();
	const [, url, repeatedUrl] = matches;
	expect(repeatedUrl).toBe(url);
	const prefix = "data:application/json;charset=utf-8;base64,";
	expect(url.startsWith(prefix)).toBe(true);
	const base64 = url.slice(prefix.length);
	const json = Buffer.from(base64, "base64");
	expect(json.toString("base64")).toBe(base64);
	const map = JSON.parse(json.toString("utf-8"));
	expect(map.sourcesContent.some(content => content?.includes("重复"))).toBe(true);
});
