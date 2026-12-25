import * as entry from "./entry.css";
import * as repeated from "./repeated.css";

function getCssChunks() {
	if (EXPORT_TYPE === "style") {
		return Array.from(window.document.getElementsByTagName("style")).map(
			style => style.textContent
		);
	}
	if (EXPORT_TYPE === "css-style-sheet") {
		const sheet = entry["default"];
		expect(sheet).toBeInstanceOf(CSSStyleSheet);
		return [sheet._cssText];
	}
	const css = entry["default"];
	expect(typeof css).toBe("string");
	return [css];
}

it("should keep each inlined anonymous @import layer and its descendants in one @layer block", () => {
	const chunks = getCssChunks();
	const css = chunks.join("\n");

	// Exactly 4 anonymous `@layer {` blocks: one per anonymous `@import ... layer`
	// (`layer-a`, `layer-b`, `layer-print`, and `print-outer -> layer-b`).
	expect(css.match(/@layer\s*\{/g)).toHaveLength(4);

	// 1. `@import "./layer-a.css" layer` wraps `.shared`, `@media print { .nested-print }`,
	// and `.layer-a` in a single anonymous `@layer` block.
	expect(css).toMatch(
		/@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*@media print\s*\{\s*\.nested-print\s*\{[^}]*\}\s*\}\s*\.layer-a\s*\{[^}]*\}\s*\}/
	);

	// 2. `@import "./layer-b.css" layer` wraps its own `.shared` and `.layer-b`
	// in one anonymous `@layer` block.
	expect(css).toMatch(
		/@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*\.layer-b\s*\{[^}]*\}\s*\}/
	);

	// 3. `@import "./layer-print.css" layer print` wraps `.shared` and `.layer-print`
	// in one `@media print { @layer { ... } }` block.
	expect(css).toMatch(
		/@media print\s*\{\s*@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*\.layer-print\s*\{[^}]*\}\s*\}\s*\}/
	);

	// 4. `@import "./print-outer.css" print` -> `@import "./layer-b.css" layer`
	// keeps `.shared` and `.layer-b` together inside `@media print { @layer { ... } }`,
	// followed by unlayered `.print-outer` under `@media print`.
	if (EXPORT_TYPE === "style") {
		expect(
			chunks.some(c =>
				/@media print\s*\{\s*@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*\.layer-b\s*\{[^}]*\}\s*\}\s*\}/.test(
					c
				)
			)
		).toBe(true);
		expect(
			chunks.some(c => /@media print\s*\{\s*\.print-outer\s*\{[^}]*\}\s*\}/.test(c))
		).toBe(true);
	} else {
		expect(css).toMatch(
			/@media print\s*\{\s*@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*\.layer-b\s*\{[^}]*\}\s*\}\s*\.print-outer\s*\{[^}]*\}\s*\}/
		);
	}
});

it("should preserve repeated anonymous @import layer occurrences in order", () => {
	if (EXPORT_TYPE === "style") {
		return;
	}
	const css =
		EXPORT_TYPE === "css-style-sheet"
			? repeated["default"]._cssText
			: repeated["default"];
	expect(css.match(/@layer\s*\{/g)).toHaveLength(3);
	expect(css).toMatch(
		/@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*@media print\s*\{\s*\.nested-print\s*\{[^}]*\}\s*\}\s*\.layer-a\s*\{[^}]*\}\s*\}\s*@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*\.layer-b\s*\{[^}]*\}\s*\}\s*@layer\s*\{\s*\.shared\s*\{[^}]*\}\s*@media print\s*\{\s*\.nested-print\s*\{[^}]*\}\s*\}\s*\.layer-a\s*\{[^}]*\}\s*\}/
	);
});
