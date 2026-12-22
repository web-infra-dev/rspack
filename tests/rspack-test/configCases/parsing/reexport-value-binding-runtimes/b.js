import { y } from "./barrel";

it("should not read the inactive re-export in runtime b", () => {
	expect(y).toBe(2);
});
