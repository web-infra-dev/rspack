import "./a.css";
import "./middle.css";
import "./b.css";

const fs = require("fs");
const path = require("path");

function countOccurrences(haystack, needle) {
	return haystack.split(needle).length - 1;
}

it("should inherit browser targets from target esVersion", () => {
	const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

	// ES2022 browsers natively support system-ui, :focus-visible, place-items, and inset
	expect(css).toContain("font-family:system-ui");
	expect(css).not.toContain("BlinkMacSystemFont");
	expect(css).toContain("place-items:center");
	expect(css).toContain("inset:0");
	expect(css).toContain(".btn:focus,.btn:focus-visible{outline:none}");

	// ES2022 browsers predate native CSS nesting, so nested rules should still be flattened
	expect(css).toContain(".nested:hover{");
});

it("should deduplicate non-adjacent identical rules while preserving cascade and @layer order", () => {
	const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

	// Non-adjacent merged multi-selector style rules, @media blocks, and @font-face rules are deduplicated
	expect(countOccurrences(css, ".fade-enter,.fade-appear{opacity:0}")).toBe(1);
	expect(countOccurrences(css, ".col{width:100%}")).toBe(1);
	expect(countOccurrences(css, "font-family:DemoFont;")).toBe(1);
	expect(countOccurrences(css, "font-family:DemoFont2;")).toBe(1);
	expect(countOccurrences(css, ".layered{color:green}")).toBe(1);

	// The last duplicate .cascade{color:red} must remain after equal-specificity .override{color:#00f}
	expect(countOccurrences(css, ".cascade{color:red}")).toBe(1);
	const blueIdx = css.indexOf(".override{color:#00f}");
	const redIdx = css.indexOf(".cascade{color:red}");
	expect(blueIdx).toBeGreaterThan(-1);
	expect(redIdx).toBeGreaterThan(blueIdx);

	// @layer declaration order (`first` before `second`, and conditional `condA` before `condB`) is preserved
	expect(css.indexOf("first")).toBeLessThan(css.indexOf("second"));
	expect(css.indexOf("condA")).toBeLessThan(css.indexOf("condB"));
});
