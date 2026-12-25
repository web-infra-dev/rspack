const fs = require("fs");
const path = require("path");

it("html minify", () => {
	const htmlPath = path.join(__dirname, "./index.html");
	const htmlContent = fs.readFileSync(htmlPath, "utf-8");
	expect(htmlContent.includes("</script></head><body></body></html>")).toBe(true);
});

it("should minify inline stylesheets and media queries", () => {
	const html = fs.readFileSync(path.join(__dirname, "index.html"), "utf-8");
	expect(html).toContain(
		'<style media="(min-width:600px),print">.test{color:red}</style>'
	);
});

it("should preserve empty media queries and invalid stylesheets", () => {
	const html = fs.readFileSync(path.join(__dirname, "index.html"), "utf-8");
	expect(html).toContain(
		'<style media="/* empty */">.invalid { color: red; invalid }</style>'
	);
});

it("should keep escaped style end tags inside CSS strings", () => {
	const html = fs.readFileSync(path.join(__dirname, "index.html"), "utf-8");
	expect(html).toContain("<\\/StYle>");
});

it("should minify style attributes in fragments and preserve invalid CSS", () => {
	const html = fs.readFileSync(path.join(__dirname, "fragment.html"), "utf-8");
	expect(html).toContain('style="margin:0"');
	expect(html).toContain('style="color: red; invalid"');
});

it("should leave inline CSS alone when minification is disabled", () => {
	const html = fs.readFileSync(path.join(__dirname, "unminified.html"), "utf-8");
	expect(html).toContain('style="margin: 0px 0px 0px 0px;"');
});

it("should preserve adjacent inline script execution boundaries", () => {
	const htmlContent = fs.readFileSync(path.join(__dirname, "index.html"), "utf-8");
	const scripts = Array.from(
		htmlContent.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script>/g),
		match => match[1]
	);
	const first = scripts.findIndex(script => script.includes("first script"));

	expect(first).toBeGreaterThanOrEqual(0);
	expect(scripts[first]).toContain("throw");
	expect(scripts[first + 1]).toContain("secondScript");
	expect(scripts[first + 1]).toContain("document.currentScript");
});
