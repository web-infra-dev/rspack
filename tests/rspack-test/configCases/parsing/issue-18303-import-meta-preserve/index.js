import.meta["\uD800"] = "runtime-surrogate";

it("preserves lone-surrogate keys on import.meta when importMeta is preserve-unknown", () => {
	const { url, webpack, "\uD800": lone } = import.meta;
	expect(url).toMatch(/^file:\/\//);
	expect(webpack).toBe(5);
	expect(lone).toBe("runtime-surrogate");
	expect(import.meta["\uD800"]).toBe("runtime-surrogate");
	expect(typeof import.meta["\uD800"]).toBe("string");
	expect(typeof import.meta[`\uD800`]).toBe("string");
});
