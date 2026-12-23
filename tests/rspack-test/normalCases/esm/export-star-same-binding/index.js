import * as barrel from "./barrel";

it("should recognize two export names for the same local binding in a cycle", () => {
	expect(barrel.x).toBe(42);
	expect(barrel.y).toBe(42);
});
