const fs = __non_webpack_require__("fs");
const path = __non_webpack_require__("path");

const getCss = root => {
	switch (CASE.exportType) {
		case "link":
			return fs.readFileSync(
				path.join(__dirname, `bundle${__STATS_I__}-root.css`),
				"utf-8"
			);
		case "style":
			return Array.from(document.getElementsByTagName("style"))
				.filter(el =>
					(el.getAttribute("data-rspack") || "").startsWith(
						`${CASE.exportType}:`
					)
				)
				.map(el => el.textContent)
				.join("\n");
		case "text":
			return root.default;
		default:
			return root.default._cssText;
	}
};

export default root => {
	it(`should build a wide acyclic chain of conditional imports once per sheet (${CASE.exportType})`, () => {
		const css = getCss(root);
		expect(css.match(/\.root \{/g)).toHaveLength(1);
		expect(css.match(/\.l1-a \{/g)).toHaveLength(1);
		expect(css.match(/\.l10-a \{/g)).toHaveLength(1);
		expect(css.match(/\.l10-b \{/g)).toHaveLength(1);
		expect(css).toMatch(/(@media screen\s*\{\s*){10}\.l10-a \{/);
	});
};
