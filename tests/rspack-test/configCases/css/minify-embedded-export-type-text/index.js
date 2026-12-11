import text from "./style.css";
import inlineWithImports from "./with-imports.css?inline";
import modText from "./mod.module.css";

it("should minify CSS embedded in JS as text", () => {
	expect(text).toBe(".a{color:red;margin:10px}");
});

it("should minify @import sub-stylesheets and conditional wrappers embedded as text", () => {
	expect(inlineWithImports).toContain(".imported{background-color:#00f}");
	expect(inlineWithImports).toContain("@media screen");
	expect(inlineWithImports).toContain("@supports (display:flex)");
	expect(inlineWithImports).toContain("@layer theme");
	expect(inlineWithImports).toContain(".conditional{gap:4px;display:flex}");
	expect(inlineWithImports).toContain(".parent{padding:8px}");
	expect(inlineWithImports).not.toContain("background-color : #0000ff");
	if (PRUNE_UNUSED_TARGET) {
		expect(inlineWithImports).not.toContain(".unused-target");
	} else {
		expect(inlineWithImports).toContain(".unused-target{color:#0f0}");
	}
});

it("should keep CSS module classes when only default text export is used", () => {
	expect(modText).toContain("{color:red}");
	expect(modText).toContain("box");
});
