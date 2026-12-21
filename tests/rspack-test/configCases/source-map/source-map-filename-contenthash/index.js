it("should contain contenthash as query parameter and path", function () {
	var fs = require("fs");
	var source = fs.readFileSync(__filename, "utf-8");
	var match = /sourceMappingURL\s*=.*-([A-Fa-f0-9]{16})\.map\?([A-Fa-f0-9]{16})-([A-Fa-f0-9]{6})/.exec(
		source
	);
	expect(match.length).toBe(4);
	const map = JSON.parse(fs.readFileSync(`${__filename}-${match[1]}.map`, "utf-8"));
	expect(map.file).toBe("bundle0.js?xxxxxxxxxxxxxxxx-xxxxxxxx");
});
