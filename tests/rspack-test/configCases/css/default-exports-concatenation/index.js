import styles from "./style.module.css";
import partial from "./partial.module.css";
import emptyStyles from "./empty.module.css";

it("should concatenate default-export CSS modules", () => {
	expect(styles).toEqual({
		button: "style.module_button",
		"btn-primary": "style.module_btn-primary",
	});
	expect(styles.button).toBe("style.module_button");
	expect(styles["btn-primary"]).toBe("style.module_btn-primary");
	expect(styles.missing).toBeUndefined();

	expect(partial.used).toBe("partial.module_used");
	expect(partial.missing).toBeUndefined();

	expect(emptyStyles).toEqual({});

	const fs = __non_webpack_require__("node:fs");
	const content = fs.readFileSync(__filename, "utf-8");
	expect(content).not.toContain("__webpack_" + "require__");
	expect(content).not.toContain("__rspack_" + "require__");
	expect(content).not.toContain("partial.module_" + "unused");
});

it("should concatenate all default-export CSS modules into one module", () => {
	const concatModules = __STATS__.modules.filter(m => m.modules);
	expect(concatModules.length).toBe(1);
	const names = concatModules[0].modules.map(m => m.name);
	expect(names).toEqual(
		expect.arrayContaining([
			expect.stringContaining("style.module.css"),
			expect.stringContaining("partial.module.css"),
			expect.stringContaining("empty.module.css"),
		]),
	);
});
