import value from "./file";

it("should invalidate the persistent cache when a file changes at the same mtime", async () => {
	if (COMPILER_INDEX < 2) {
		expect(value).toBe("before");
		await NEXT_START();
	} else {
		expect(value).toBe("after!");
	}
});
