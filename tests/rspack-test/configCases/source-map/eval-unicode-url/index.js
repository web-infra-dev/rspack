const fs = require("fs");

it("should encode non-ASCII characters in eval source URLs", () => {
	const source = fs.readFileSync(__filename, "utf-8");
	expect(source).toContain("//# sourceURL=" + encodeURI("webpack:///café.js"));
});
