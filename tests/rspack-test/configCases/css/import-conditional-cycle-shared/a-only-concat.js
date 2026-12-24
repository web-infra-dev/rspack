import "./a.css";

it("should keep the import cycle check of a copy in a concatenated style module", () => {
	const css = Array.from(document.getElementsByTagName("style"))
		.filter(el =>
			(el.getAttribute("data-rspack") || "").startsWith(`${CASE.uniqueName}:`)
		)
		.map(el => el.textContent)
		.join("\n");
	expect(css.match(/\.a \{/g)).toHaveLength(1);
	expect(css.match(/\.b \{/g)).toHaveLength(1);
	expect(css).not.toMatch(/@media screen/);
});
