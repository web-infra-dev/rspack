import { value } from "./barrel";

it("should keep a static binding from a sibling with unknown exports", () => {
	expect(value).toBe(42);
});
