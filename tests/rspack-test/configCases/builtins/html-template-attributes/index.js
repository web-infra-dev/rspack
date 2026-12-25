const fs = require("fs");
const path = require("path");

for (const filename of [
	"injected.html",
	"function.html",
	"builtin.html",
	"conditional.html"
]) {
	it(`should preserve boolean and string attributes in ${filename}`, () => {
		const html = fs.readFileSync(path.join(__dirname, filename), "utf-8");
		expect(html).toMatch(/\sdefer[\s>]/);
		expect(html).toContain('data-is-initial="true"');
		expect(html).toContain('data-empty=""');
		expect(html).not.toMatch(/\s(?:async|nonce)\b/);
	});
}
