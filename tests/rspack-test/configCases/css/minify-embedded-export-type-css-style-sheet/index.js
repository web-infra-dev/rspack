import sheet from "./style.css";
import attrSheet from "./attr.css" with { type: "css" };

it("should minify CSS embedded for exportType css-style-sheet", () => {
	expect(sheet).toBeInstanceOf(CSSStyleSheet);
	expect(sheet._cssText).toBe(".imported{padding:4px}.a{color:red;margin:10px}");
	expect(sheet.cssRules.length).toBe(2);
});

it("should minify CSS imported with { type: 'css' } attribute", () => {
	expect(attrSheet).toBeInstanceOf(CSSStyleSheet);
	expect(attrSheet._cssText).toBe(".attr{color:#00f;border-radius:4px}");
	expect(attrSheet.cssRules.length).toBe(1);
});
