import { x } from "./barrel";

it("should not read the inactive re-export in runtime a", () => {
	expect(x).toBe(1);
});
