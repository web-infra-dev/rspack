const fs = require("fs");
const path = require("path");

it("html template content", () => {
	const htmlPath = path.join(__dirname, "./index.html");
	const htmlContent = fs.readFileSync(htmlPath, "utf-8");
	expect(htmlContent.includes("<div>production</div>")).toBe(true);
	expect(htmlContent).toContain(String.raw`<p>中"\é\</p>`);
	expect(htmlContent).toContain(String.raw`<p>中中"+é\</p>`);
	expect(htmlContent).toContain(String.raw`<p>😀"'\é\</p>`);
	expect(htmlContent).toContain(String.raw`<p>😀'"\é\</p>`);
	expect(htmlContent).toContain("<p>AB</p>");
	expect(htmlContent).toContain(String.raw`<p>中中\\test</p>`);
	expect(htmlContent).toContain(String.raw`<p>中中\\test!</p>`);
	expect(htmlContent).toContain(String.raw`<p>x\\"y</p>`);
	expect(htmlContent).toContain(String.raw`<p>x\\'y</p>`);
	expect(htmlContent).toContain(String.raw`<p>C:\\café\\</p>`);
	expect(htmlContent).toContain(String.raw`<p>C:\\café\</p>`);
	expect(htmlContent).toContain(String.raw`<p>x\'café\</p>`);
	expect(htmlContent).toContain(`<p>loop:AB</p>`);
	expect(htmlContent).toContain(`<p>range:012</p>`);
	expect(htmlContent).toMatch(/<p>files:[^<]*\.js;<\/p>/);
});
