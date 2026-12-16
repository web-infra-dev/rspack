const fs = require("fs");

it("should include a debug ID and the module ID in eval source maps", function() {
  const source = fs.readFileSync(__filename, "utf-8");
	const match = /\/\/# sourceMappingURL\s*=\s*data:application\/json;charset=utf-8;base64,(.*)\\n\/\/#/.exec(source);
	const mapString = Buffer.from(match[1], 'base64').toString('utf-8');
	const map = JSON.parse(mapString);
	expect(map).toHaveProperty("sourcesContent");
	expect(map).toHaveProperty("debugId");
	expect(
		/[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}/i.test(map.debugId)
	).toBe(true);
	expect(map.file).toBe(module.id);
});

if (Math.random() < 0) require("./test.js");
