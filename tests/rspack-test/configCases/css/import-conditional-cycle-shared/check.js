const fs = __non_webpack_require__("fs");
const path = __non_webpack_require__("path");

const readCss = name =>
	fs.readFileSync(
		path.join(__dirname, `bundle${__STATS_I__}-${name}.css`),
		"utf-8"
	);

const getText = mod =>
	CASE.exportType === "text" ? mod.default : mod.default._cssText;

const getStyles = () =>
	Array.from(document.getElementsByTagName("style"))
		.filter(el =>
			(el.getAttribute("data-rspack") || "").startsWith(`${CASE.uniqueName}:`)
		)
		.map(el => el.textContent)
		.join("\n");

export default (a, c, sa, sc) => {
	it(`should decide shared stylesheet import cycles per path (${CASE.uniqueName})`, () => {
		if (CASE.exportType === "style") {
			const css = getStyles();
			if (CASE.first === "a") {
				// `b` runs inside `a` first, where its import of `a` is a cycle
				expect(css.match(/\.a \{/g)).toHaveLength(1);
				expect(css).not.toMatch(/@media screen\s*\{\s*\.a \{/);
			} else {
				expect(css.match(/\.a \{/g)).toHaveLength(2);
				expect(css).toMatch(/@media screen\s*\{\s*\.a \{/);
			}
			expect(css.match(/\.b \{/g)).toHaveLength(1);
			expect(css.match(/\.sa \{/g)).toHaveLength(2);
			expect(css).toMatch(/@media screen\s*\{\s*@media print\s*\{\s*\.sa \{/);
			expect(css.match(/\.sb \{/g)).toHaveLength(1);
			expect(css).toMatch(/@media screen\s*\{\s*\.sb \{/);
			expect(css.match(/\.sc \{/g)).toHaveLength(1);
			return;
		}
		const aCss = CASE.exportType === "link" ? readCss("a") : getText(a);
		const cCss = CASE.exportType === "link" ? readCss("c") : getText(c);
		expect(aCss.match(/\.a \{/g)).toHaveLength(1);
		expect(aCss.match(/\.b \{/g)).toHaveLength(1);
		expect(aCss).not.toMatch(/@media/);
		expect(cCss.match(/\.a \{/g)).toHaveLength(1);
		expect(cCss.match(/\.b \{/g)).toHaveLength(1);
		expect(cCss).toMatch(/@media screen\s*\{\s*\.a \{/);
		expect(cCss).not.toMatch(/@media screen\s*\{\s*\.b \{/);

		const saCss = CASE.exportType === "link" ? readCss("sa") : getText(sa);
		const scCss = CASE.exportType === "link" ? readCss("sc") : getText(sc);
		expect(saCss.match(/\.sa \{/g)).toHaveLength(1);
		expect(saCss).not.toMatch(/print/);
		expect(saCss.match(/\.sb \{/g)).toHaveLength(1);
		expect(saCss).toMatch(/@media screen\s*\{\s*\.sb \{/);
		expect(scCss.match(/\.sa \{/g)).toHaveLength(1);
		expect(scCss.match(/\.sb \{/g)).toHaveLength(1);
		if (CASE.exportType === "link") {
			expect(scCss).toMatch(/@media screen\s*\{\s*@media print\s*\{\s*\.sa \{/);
			expect(scCss).toMatch(/@media screen\s*\{\s*\.sb \{/);
		} else {
			expect(scCss).toMatch(
				/@media screen\s*\{\s*@media print\s*\{\s*\.sa \{[^}]*\}\s*\}\s*\.sb \{/
			);
		}
	});
};
