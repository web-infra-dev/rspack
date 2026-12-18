it("should look up chunk filenames in maps hoisted out of the filename function", async () => {
	const [a, b, c] = await Promise.all([
		import(/* webpackChunkName: "chunk-a" */ "./a"),
		import(/* webpackChunkName: "chunk-b" */ "./b"),
		import(/* webpackChunkName: "chunk-c" */ "./c")
	]);
	expect([a.value, b.value, c.value]).toEqual(["a", "b", "c"]);
	const source = __webpack_get_script_filename__.toString();
	expect(source).toMatch(/\bm0\[chunkId\]/);
	expect(source.includes("static-")).toBe(STATIC_URL);
});
