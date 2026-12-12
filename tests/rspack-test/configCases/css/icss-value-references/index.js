import * as values from "./at-rule-value.module.css";
import * as globalValues from "./global.css";
import * as noScoping from "./no-scoping.module.css";
import * as references from "./references.module.css";
import { readFileSync } from "fs";
import { join } from "path";

it("should substitute webpack's @value media queries and selectors", () => {
	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");
	expect(values.small).toBe("(max-width: 599px)");
	expect(values["colorValue-v3"]).toBe(".red");
	expect(css).toContain("@media (max-width: 599px) {");
	expect(css).toContain(".red {\n\tcolor: .red;");
	expect(css).not.toContain("@media small");
	expect(css).not.toContain("colorValue-v3 {");
});

it("should not leak dashed @value imports into plain identifier values", () => {
	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");
	expect(values["--red"]).toBe("var(--color)");
	expect(values.named).toBe("red");
	expect(values["v-color"]).toBe("red");
	expect(values.override).toBe("red");
	expect(css).toContain("color: var(--color);");
	expect(css).toContain("color: red;\n\tbackground-color: #0f0;");
	expect(css).toContain(`:root { ${values.color}: red; }`);
	expect(css).toContain(`.${values["override-cls"]} {\n\tcolor: red;\n}`);
});

it("should substitute @value in a global keyframe name", () => {
	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");
	expect(values.keyframeName).toBe("globalPulse");
	expect(css).toContain("@keyframes globalPulse {");
});

it("should substitute @value in global mode at-rule names and not scope global counter-styles", () => {
	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");
	expect(globalValues.animName).toBe("globalPulse");
	expect(globalValues.counterName).toBe("globalCounter");
	expect(globalValues.containerName).toBe("globalContainer");
	expect(globalValues).not.toHaveProperty("plainGlobalCounter");
	expect(css).toContain("animation: globalPulse 2s linear;");
	expect(css).toContain("list-style: globalCounter;");
	expect(css).toContain("container-name: globalContainer;");
	expect(css).toContain("@keyframes globalPulse {");
	expect(css).toContain("@-webkit-keyframes globalPulse {");
	expect(css).toContain("@counter-style globalCounter {");
	expect(css).toContain("@counter-style plainGlobalCounter {");
	expect(css).toContain("@container globalContainer (min-width: 400px) {");
});

it("should substitute @value in at-rule names when scoping options are disabled", () => {
	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");
	expect(noScoping.animName).toBe("unscopedPulse");
	expect(noScoping.counterName).toBe("unscopedCounter");
	expect(noScoping.containerName).toBe("unscopedContainer");
	expect(css).toContain("animation: unscopedPulse 2s linear;");
	expect(css).toContain("list-style: unscopedCounter;");
	expect(css).toContain("container-name: unscopedContainer;");
	expect(css).toContain("@keyframes unscopedPulse {");
	expect(css).toContain("@counter-style unscopedCounter {");
	expect(css).toContain("@container unscopedContainer (min-width: 400px) {");
	expect(css).toContain("@font-palette-values --fontPaletteAlias {");
	expect(css).toContain("@keyframes declaredBeforeValue {");
});

it("should substitute references throughout selector and at-rule preludes", () => {
	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");
	expect(references.selector).toBe(".globalThing");
	expect(css).toContain(".globalThing { color: blue; }");
	expect(css).toContain("article .globalThing, section > .globalThing {");
	expect(css).toContain(":is(.globalThing) {");
	expect(css).toContain("& .globalThing {");
	expect(css).toContain("@media screen and (max-width: 599px) {");
	expect(css).toContain("@supports (display: grid) {");
	expect(css).toContain("article other-selector-value, section > reexport-selector-value {");
	expect(css).toContain("selector: blue;");
	expect(css).toContain('content: "selector mq";');
});
