it("should build the chunk filename map once, outside the filename function", async () => {
	const [a, b] = await Promise.all([
		import(/* webpackChunkName: "chunk-a" */ "./a"),
		import(/* webpackChunkName: "chunk-b" */ "./b")
	]);
	expect(a.value).toBe("a");
	expect(b.value).toBe("b");
	const source = __webpack_get_script_filename__.toString();
	expect(source).not.toMatch(/[a-f0-9]{8,}/);
	expect(source).not.toContain("chunk-a");
});
