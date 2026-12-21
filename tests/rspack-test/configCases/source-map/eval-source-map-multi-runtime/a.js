import { a } from "./lib";

it("should use the entry and shared module IDs as eval source map filenames", () => {
	expect(a).toBe("a");
	const fs = require("fs");
	const source = fs.readFileSync(__filename, "utf-8");
	const regex = /sourceMappingURL\s*=\s*data:application\/json;charset=utf-8;base64,(.*)\\n\/\/#/g;
	const files = [];
	let match;
	while (match = regex.exec(source)) {
		const base64 = match[1];
		const map = JSON.parse(Buffer.from(base64, "base64").toString("utf-8"));
		files.push(map.file);
	}
	expect(files).toHaveLength(2);
	expect(files).toContain(module.id);
	expect(files).toContain(require.resolve("./lib"));
});
