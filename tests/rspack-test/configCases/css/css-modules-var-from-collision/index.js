import * as styles from "./consumer.module.css";

it("should resolve var(... from ...) when target also declares a same-named class", () => {
	const fs = require("fs");
	const path = require("path");
	const css = fs.readFileSync(path.join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");

	if (__STATS_I__ === 0) {
		expect(styles).toEqual(
			nsObj({
				box: "consumer_module_css-box",
			}),
		);
		expect(css).toContain("--target_module_css-foo: red;");
		expect(css).toContain("color: var(--target_module_css-foo);");
		expect(css).toContain("--target_module_css-bar: orange;");
		expect(css).toContain("caret-color: var(--target_module_css-bar);");
		expect(css).toContain("--camel_module_css-camel-var: teal;");
		expect(css).toContain("accent-color: var(--camel_module_css-camel-var);");
		expect(css).toContain("background-color: var(--foo);");
		expect(css).toContain("border-color: var(--global-var);");
		expect(css).toContain("outline-color: var(--missing);");
	} else {
		expect(styles).toEqual(
			nsObj({
				box: "consumer-box",
			}),
		);
		expect(css).toContain("--target-foo:red");
		expect(css).toContain("color:var(--target-foo)");
		expect(css).toContain("--target-bar:orange");
		expect(css).toContain("caret-color:var(--target-bar)");
		expect(css).toContain("--camel-camel-var:teal");
		expect(css).toContain("accent-color:var(--camel-camel-var)");
		expect(css).toContain("background-color:var(--foo)");
		expect(css).toContain("border-color:var(--global-var)");
		expect(css).toContain("outline-color:var(--missing)");
		expect(css).not.toContain("--target-unused-both");
		expect(css).not.toContain("--camel-unused-camel");
	}

	expect(css).not.toContain('from "');
	expect(css).not.toContain("from global");
});
