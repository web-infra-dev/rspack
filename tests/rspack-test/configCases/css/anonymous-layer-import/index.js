import * as entry from "./entry.css";

const fs = require("fs");
const path = require("path");

function getRenderedCss() {
	if (EXPORT_TYPE === "link") {
		return fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");
	}
	if (EXPORT_TYPE === "style") {
		return Array.from(window.document.getElementsByTagName("style"))
			.map(style => style.textContent)
			.join("\n");
	}
	if (EXPORT_TYPE === "css-style-sheet") {
		const sheet = entry["default"];
		expect(sheet).toBeInstanceOf(CSSStyleSheet);
		return sheet._cssText;
	}
	const css = entry["default"];
	expect(typeof css).toBe("string");
	return css;
}

function escapeRegExp(str) {
	return str.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

it("should share one deterministic anonymous layer across imported descendants and keep distinct imports separate", () => {
	const css = getRenderedCss();

	// Every anonymous @layer should carry a deterministic synthetic layer name
	// rather than bare `@layer {`.
	expect(css).not.toMatch(/@layer\s*\{/);

	// Extract layer names for each top-level anonymous @import.
	const layerAMatch = css.match(
		/@layer (rspack-anonymous-[0-9a-f]+)\s*\{\s*\.layer-a\s*\{/
	);
	const layerBMatch = css.match(
		/@layer (rspack-anonymous-[0-9a-f]+)\s*\{\s*\.layer-b\s*\{/
	);
	const layerPrintMatch = css.match(
		/@media print\s*\{\s*@layer (rspack-anonymous-[0-9a-f]+)\s*\{\s*\.layer-print\s*\{/
	);
	const printInnerMatch = css.match(
		/@media print\s*\{\s*@layer (rspack-anonymous-[0-9a-f]+)\s*\{\s*\.print-inner-layer\s*\{/
	);

	expect(layerAMatch).not.toBeNull();
	expect(layerBMatch).not.toBeNull();
	expect(layerPrintMatch).not.toBeNull();
	expect(printInnerMatch).not.toBeNull();

	const layerA = layerAMatch[1];
	const layerB = layerBMatch[1];
	const layerPrint = layerPrintMatch[1];
	const printInner = printInnerMatch[1];

	// Each distinct anonymous `@import ... layer` must establish its own layer.
	expect(new Set([layerA, layerB, layerPrint, printInner]).size).toBe(4);

	// `layer-a` descendants (plain `@import`, `@import ... print`, and external
	// `@import`) must reuse `layerA`, ordered before `.layer-a`.
	expect(css).toMatch(
		new RegExp(`@layer ${escapeRegExp(layerA)}\\s*\\{\\s*\\.shared\\s*\\{`)
	);
	expect(css).toMatch(
		new RegExp(
			`@layer ${escapeRegExp(layerA)}\\s*\\{\\s*@media print\\s*\\{\\s*\\.nested-print\\s*\\{`
		)
	);
	if (EXPORT_TYPE === "link" || EXPORT_TYPE === "style") {
		expect(css).toContain(
			`@import url("https://example.com/layer-a-external.css") layer(${layerA});`
		);
	}

	// `layer-b` must get its own copy of `shared.css` in `layerB` (not
	// deduplicated into `layerA`).
	expect(css).toMatch(
		new RegExp(`@layer ${escapeRegExp(layerB)}\\s*\\{\\s*\\.shared\\s*\\{`)
	);
	expect(css.split("color: red !important").length - 1).toBe(2);

	const sharedInAIndex = css.search(
		new RegExp(`@layer ${escapeRegExp(layerA)}\\s*\\{\\s*\\.shared\\s*\\{`)
	);
	const nestedPrintIndex = css.indexOf(".nested-print");
	const layerAIndex = css.indexOf(".layer-a");
	const sharedInBIndex = css.search(
		new RegExp(`@layer ${escapeRegExp(layerB)}\\s*\\{\\s*\\.shared\\s*\\{`)
	);
	const layerBIndex = css.indexOf(".layer-b");
	expect(sharedInAIndex).toBeLessThan(nestedPrintIndex);
	expect(nestedPrintIndex).toBeLessThan(layerAIndex);
	expect(layerAIndex).toBeLessThan(sharedInBIndex);
	expect(sharedInBIndex).toBeLessThan(layerBIndex);

	// `@import "./layer-print.css" layer print` must wrap both child and parent
	// inside `@media print` and the same `layerPrint`.
	expect(css).toMatch(
		new RegExp(
			`@media print\\s*\\{\\s*@layer ${escapeRegExp(layerPrint)}\\s*\\{\\s*\\.layer-print-child\\s*\\{`
		)
	);
	expect(css.indexOf(".layer-print-child")).toBeLessThan(
		css.indexOf(".layer-print {")
	);

	// `@import "./print-outer.css" print` -> `@import "./print-inner-layer.css" layer`
	// -> `@import "./print-inner-child.css"` must wrap both inner sheets inside
	// `@media print` and `printInner`, followed by unlayered `.print-outer` in `@media print`.
	expect(css).toMatch(
		new RegExp(
			`@media print\\s*\\{\\s*@layer ${escapeRegExp(printInner)}\\s*\\{\\s*\\.print-inner-child\\s*\\{`
		)
	);
	expect(css).toMatch(/@media print\s*\{\s*\.print-outer\s*\{/);
	expect(css.indexOf(".print-inner-child")).toBeLessThan(
		css.indexOf(".print-inner-layer")
	);
	expect(css.indexOf(".print-inner-layer")).toBeLessThan(
		css.indexOf(".print-outer")
	);
});
