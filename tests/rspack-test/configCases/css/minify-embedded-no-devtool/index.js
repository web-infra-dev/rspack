import text from "./style.css";

it("should minify embedded CSS without leaking a source map when devtool is false", () => {
	expect(text).toBe(".a{color:red;margin:10px}");
	expect(text).not.toContain("sourceMappingURL");
	expect(text).not.toContain("sourcesContent");
});
