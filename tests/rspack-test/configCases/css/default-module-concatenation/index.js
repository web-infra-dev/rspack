import { title as base } from "./base.css";
import * as theme from "./theme.module.css";

it("should concatenate CSS Modules and preserve their styles in import order", () => {
	const names = __STATS__.modules.flatMap(
		m => m.modules?.map(inner => inner.name) ?? []
	);
	expect(names).toContain("./base.css");
	expect(names).toContain("./theme.module.css");

	expect(base).not.toBe(theme.title);
	const css = getLinkSheet(document.getElementsByTagName("link")[0]);
	expect(css).toContain(`.${base}`);
	expect(css).toContain(`.${theme.title}`);
	expect(css.indexOf(`.${base}`)).toBeLessThan(css.indexOf(`.${theme.title}`));
});

it("should keep imported custom properties on the CSS Module namespace", () => {
	const { accent } = { ...theme };
	expect(accent).toMatch(/^--/);
	expect(getLinkSheet(document.getElementsByTagName("link")[0])).toContain(`${accent}: blue`);
});
