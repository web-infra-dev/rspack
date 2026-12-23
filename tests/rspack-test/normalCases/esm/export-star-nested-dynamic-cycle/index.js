import { value } from "./barrel";

it("should follow dynamic star chains that lead back to the barrel", () => {
	expect(value).toBe(42);
});
