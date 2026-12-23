import { value } from "./index";

const initial = value;

it("should preserve an initialized first path when a later star closes a cycle", () => {
	expect(initial).toBe(42);
});
