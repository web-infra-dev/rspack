// `shared-a` and `shared-b` are shared packages that import CSS. The application
// imports both of them through a barrel file, but it uses only `shared-a`. Tree
// shaking removes every import of `shared-b`, so the CSS of `shared-b` must not
// be in the output.
it("should not emit the CSS of a shared module that tree shaking removed", async () => {
	const { default: value } = await import("./app");
	expect(value).toBe("shared-a");

	const fs = require("fs");
	const path = require("path");
	const css = fs
		.readdirSync(__STATS__.outputPath)
		.filter(file => file.endsWith(".css"))
		.map(file => fs.readFileSync(path.join(__STATS__.outputPath, file), "utf-8"))
		.join("\n");

	expect(css).toContain(".shared-a");
	expect(css).not.toContain(".shared-b");
});
