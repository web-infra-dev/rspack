import * as style from "./style.css";
import * as loaded from "./loaded.css";

const fs = __non_webpack_require__("fs");
const path = __non_webpack_require__("path");

function getCss(mod, cssName) {
	if (EXPORT_TYPE === "link") {
		return fs.readFileSync(
			path.join(__dirname, `bundle${__STATS_I__}-${cssName}.css`),
			"utf-8"
		);
	}
	if (EXPORT_TYPE === "style") {
		return Array.from(document.getElementsByTagName("style"))
			.filter(el =>
				(el.getAttribute("data-rspack") || "").startsWith(`${UNIQUE_NAME}:`)
			)
			.map(el => el.textContent)
			.join("\n");
	}
	if (EXPORT_TYPE === "text") {
		return mod.default;
	}
	return mod.default._cssText;
}

it(`should end conditional @import cycles cleanly (${EXPORT_TYPE})`, () => {
	const css = getCss(style, "style");
	expect(css.match(/\.self \{/g)).toHaveLength(1);
	expect(css.match(/\.loop-a \{/g)).toHaveLength(1);
	expect(css.match(/\.loop-b \{/g)).toHaveLength(1);
	expect(css.match(/\.style \{/g)).toHaveLength(1);
	expect(css.match(/\.x \{/g)).toHaveLength(1);
	expect(css.match(/\.a \{/g)).toHaveLength(1);
	expect(css.match(/\.b \{/g)).toHaveLength(1);
	expect(css.match(/\.d \{/g)).toHaveLength(1);
	expect(css).toMatch(/@media screen\s*\{\s*\.self \{/);
	expect(css).toMatch(/@media print\s*\{\s*@media \(min-width: 1px\)\s*\{\s*\.loop-b \{/);
	expect(css).not.toMatch(/min-width: 2px/);
	expect(css).toMatch(/@media screen\s*\{\s*@media print\s*\{\s*\.d \{/);
	expect(css).not.toMatch(/min-width: 3px/);
});

it(`should distinguish loader variants on conditional @import (${EXPORT_TYPE})`, () => {
	const css = getCss(loaded, "loaded");
	expect(css.match(/\.wrapped \{/g)).toHaveLength(1);
	expect(css.match(/\.loaded-loop \{/g)).toHaveLength(1);
	expect(css.match(/\.loaded-entry \{/g)).toHaveLength(1);
	expect(css).toMatch(/@media print\s*\{\s*@media screen\s*\{\s*\.loaded-loop \{/);
});
