const fs = __non_webpack_require__("fs");
const path = __non_webpack_require__("path");

function readCss(name) {
	return fs.readFileSync(
		path.join(__dirname, `bundle${__STATS_I__}-${name}.css`),
		"utf-8"
	);
}

it(`should end conditional @import cycles cleanly (${EXPORT_TYPE})`, () => {
	const css = readCss("style");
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
	const css = readCss("loaded");
	expect(css.match(/\.wrapped \{/g)).toHaveLength(1);
	expect(css.match(/\.loaded-loop \{/g)).toHaveLength(1);
	expect(css.match(/\.loaded-entry \{/g)).toHaveLength(1);
	expect(css).toMatch(/@media print\s*\{\s*@media screen\s*\{\s*\.loaded-loop \{/);
});
