import "./style.css";
import * as nestedStyles from "./nested.module.css";

const fs = __non_webpack_require__("fs");
const path = __non_webpack_require__("path");

it("should hoist top-level @import rules after other rules like css-loader", () => {
	const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

	const externalIdx = css.indexOf(
		'@import url("https://fonts.googleapis.com/css2?family=Inter");'
	);
	const localIdx = css.indexOf(".local");
	const layerIdx = css.indexOf("@layer theme, base, utilities;");
	const ignoredIdx = css.indexOf(
		'@import /* webpackIgnore: true */ url("./ignored.css");'
	);
	const nestedImportIdx = css.indexOf('@import url("./nested.css");');
	const afterIdx = css.indexOf(".after");

	expect(externalIdx).toBe(0);
	expect(localIdx).toBeGreaterThan(externalIdx);
	expect(layerIdx).toBeGreaterThan(localIdx);
	expect(ignoredIdx).toBeGreaterThan(layerIdx);
	expect(nestedImportIdx).toBeGreaterThan(ignoredIdx);
	expect(afterIdx).toBeGreaterThan(nestedImportIdx);
	expect(css).not.toContain('@import "./local.css"');

	expect(nestedStyles.a).toBeTruthy();
	expect(nestedStyles.b).toBeTruthy();
	expect(css).toContain('@import "./missing.css";');
	expect(css).toContain('@import "./missing-after-block.css";');
	expect(css).toContain(
		'@import "./ignored-fn.css" supports(f(; url(./missing.png)));'
	);
	expect(css).toContain(
		'@import "./ignored-brace-fn.css" supports(f({} url(./missing.png)));'
	);
	expect(css).toContain('@import "./missing-with-body.css" { color: red; }');

	const afterMalformedIdx = css.indexOf(".hoisted-after-malformed");
	const eofThemeIdx = css.indexOf(".eof-theme");
	expect(afterMalformedIdx).toBeGreaterThan(localIdx);
	expect(eofThemeIdx).toBeGreaterThan(afterMalformedIdx);
	expect(layerIdx).toBeGreaterThan(eofThemeIdx);
	expect(css).not.toContain('@import "./after-malformed.css"');
	expect(css).not.toContain('@import "./eof-theme.css"');
	expect(css).toContain('.broken @import "./missing-in-selector.css";');
});
