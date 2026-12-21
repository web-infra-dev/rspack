import value from "./toggle";

it("should evict only unused cache entries after maxAge", async () => {
	expect(value).toBe(COMPILER_INDEX === 1 ? "skip" : "cold");
	if (COMPILER_INDEX < 2) await NEXT_START();
});
