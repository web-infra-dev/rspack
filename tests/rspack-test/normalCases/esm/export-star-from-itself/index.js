import { half, sum } from "./barrel";

it("should ignore a self re-export before a nested star", () => {
	expect(half(sum(1, 3))).toBe(2);
});
