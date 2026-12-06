import * as styles from "./consumer.module.css";

it("should resolve var(... from ...) when target also declares a same-named class", () => {
	const fs = require("fs");
	const path = require("path");
	expect(styles).toEqual(
		nsObj({
			box: "consumer_module_css-box",
		}),
	);
	const css = fs.readFileSync(path.join(__dirname, "bundle0.css"), "utf-8");
	expect(css).toContain("--target_module_css-foo: red;");
	expect(css).toContain("color: var(--target_module_css-foo);");
	expect(css).toContain("background-color: var(--foo);");
	expect(css).toContain("border-color: var(--global-var);");
	expect(css).toContain("outline-color: var(--missing);");
	expect(css).not.toContain('from "');
	expect(css).not.toContain("from global");
});
