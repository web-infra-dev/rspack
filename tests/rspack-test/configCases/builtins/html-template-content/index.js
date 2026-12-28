const fs = require("fs");
const path = require("path");

it("html template content", () => {
	const htmlPath = path.join(__dirname, "./index.html");
	const htmlContent = fs.readFileSync(htmlPath, "utf-8");
	expect(htmlContent).toContain("<div>production</div>");
	expect(htmlContent).toContain("<p>AB</p>");
	expect(htmlContent).toContain(String.raw`<p>中中\\test!</p>`);
	expect(htmlContent).toContain(String.raw`<p>中\"文😀\'é</p>`);
	expect(htmlContent).toContain(String.raw`<p>x\\\"y</p>`);
	expect(htmlContent).toContain(String.raw`<p>C:\\café\\file</p>`);
	expect(htmlContent).toContain(`<p>a'bc"d</p>`);
	expect(htmlContent).toContain("<p>percent:中% 7%</p>");
	expect(htmlContent).toContain("<p>unicode:0A1中2😀</p>");
	expect(htmlContent).toContain("<p>nested:0A1A</p>");
	expect(htmlContent).toContain("<p>condition:production</p>");
	expect(htmlContent).toContain(`<p>loop:AB</p>`);
	expect(htmlContent).toContain(`<p>range:012</p>`);
	expect(htmlContent).toMatch(/<p>files:[^<]*\.js;<\/p>/);
});
