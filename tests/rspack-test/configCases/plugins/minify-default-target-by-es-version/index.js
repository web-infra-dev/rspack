import "./index.css";

const fs = require("fs");
const path = require("path");

it("should inherit browser targets from target esVersion", () => {
	const css = fs.readFileSync(
		path.resolve(__dirname, `${__TARGET__}-main.css`),
		"utf-8"
	);

	if (__TARGET__ === "es2022") {
		// ES2022 browsers natively support system-ui, :focus-visible, place-items, and inset
		expect(css).toContain("font-family:system-ui");
		expect(css).not.toContain("BlinkMacSystemFont");
		expect(css).toContain("place-items:center");
		expect(css).toContain("inset:0");
		expect(css).toContain(".btn:focus,.btn:focus-visible{outline:none}");
		// ES2022 browsers predate native CSS nesting, so nested rules should still be flattened
		expect(css).toContain(".nested:hover{");
	} else {
		// ES2015 falls back to 'fully supports es6', expanding system-ui and keeping top/right/bottom/left
		expect(css).toContain("BlinkMacSystemFont");
		expect(css).not.toContain("inset:0");
	}
});
