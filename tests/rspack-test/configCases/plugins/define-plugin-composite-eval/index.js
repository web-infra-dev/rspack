const sentinel = "intact";
const lang = "en";

it("should not panic when concatenating DefinePlugin wrapped expressions", () => {
	expect(sentinel).toBe("intact");
	expect("/" + PATH).toBe("/prefix-en");
	expect("/" + PATH === "/prefix-en").toBe(true);
	expect("/" + typeof BAR).toBe("/undefined");
	expect(typeof PATH).toBe("string");
	if (typeof PATH !== "string") require("fail");
});

it("should not corrupt module output for DefinePlugin wrapped and template context imports", async () => {
	expect(sentinel).toBe("intact");
	await expect(import(SUB_PATH)).rejects.toThrow("Cannot find module './dir/en'");
	expect((await import(SUB_PATH + ".js")).default).toBe("en");
	expect((await import("./dir/" + SUFFIX_PATH)).default).toBe("en");
	expect(() => require(SUB_PATH)).toThrow("Cannot find module './dir/en'");
	await expect(import(TPL_PATH)).rejects.toThrow("Cannot find module './dir/en'");
	expect(require(STATIC_RAW_TPL)).toBe("en");
});

it("should not corrupt module output for DefinePlugin conditional and array expressions", async () => {
	expect(sentinel).toBe("intact");
	let useEn = true;
	expect(() => require(COND_PATH)).toThrow("Cannot find module './dir/en'");
	await expect(import(COND_PATH)).rejects.toThrow(
		"Cannot find module './dir/en'"
	);
	useEn = false;
	expect(() => require(COND_PATH)).toThrow("Cannot find module './dir/fr'");
	expect(require(CONST_COND_PATH)).toBe("en");
	expect(require(String(STATIC_PARTS))).toBe("en");

	if (module.hot) {
		module.hot.accept(HMR_DEPS, () => {});
		module.hot.decline(HMR_DEPS);
	}
});

it("should handle parenthesized and multi-part wrapped expressions in + and concat", async () => {
	expect((await import("./dir/" + ("sub/" + lang))).default).toBe("sub-en");
	expect((await import("./dir/" + (SUB_DIR + lang))).default).toBe("sub-en");
	expect((await import("./dir/" + "sub/".concat(lang))).default).toBe("sub-en");
	expect((await import("./dir/" + ("sub/").concat(lang))).default).toBe(
		"sub-en"
	);
	expect((await import(("./dir/") + "sub/".concat(lang))).default).toBe(
		"sub-en"
	);
	expect((await import(("./dir/" + lang) + ".js")).default).toBe("en");
	expect((await import("./dir/" + lang + ("-a") + ".js")).default).toBe("en-a");
	expect((await import("./dir/" + lang + "-a" + (".js"))).default).toBe("en-a");
	expect((await import(("./dir/" + lang).concat("-a") + ".js")).default).toBe(
		"en-a"
	);
	expect((await import("./dir/".concat(lang, ("."), "js"))).default).toBe("en");
	expect((await import("./dir/".concat(lang, ".", ("js")))).default).toBe("en");
	expect(
		(await import("./dir/".concat(lang, ".js?", "raw"))).default.trim()
	).toBe('module.exports = "en";');
	expect(
		(await import("./dir/".concat(lang, (".js?"), ("raw")))).default.trim()
	).toBe('module.exports = "en";');
	expect(
		(await import(("./dir/" + lang + ".js?").concat("raw"))).default.trim()
	).toBe('module.exports = "en";');
	expect(
		(await import("./dir/" + (true ? "sub/" + lang : "other"))).default
	).toBe("sub-en");
});
