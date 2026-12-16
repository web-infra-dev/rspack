const fs = require("fs");
const path = require("path");

/* @LICENSE uppercase */
// @Preserve mixed case
/* @copyright only */

it("should respect flags on the default extraction pattern", () => {
	const content = fs.readFileSync(
		path.resolve(__dirname, "bundle0.js.LICENSE.txt"),
		"utf-8"
	);
	expect(content).toContain("@LICENSE uppercase");
	expect(content).toContain("// @Preserve mixed case");
	expect(content).not.toContain("@copyright only");
});
