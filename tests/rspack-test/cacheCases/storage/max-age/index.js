import hot from "./hot";
import value from "./toggle";

it("should only evict entries that were not used on restart", async () => {
	expect(hot).toBe("hot");
	expect(value).toBe(COMPILER_INDEX === 1 ? "skip" : "cold");
	if (COMPILER_INDEX < 2) await NEXT_START();
});
