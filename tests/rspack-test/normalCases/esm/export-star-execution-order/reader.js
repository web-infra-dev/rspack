import { forwarded, value } from "./index";

const initial = value;
const initialForwarded = forwarded;

it("should preserve an initialized first path when a later star closes a cycle", () => {
	expect(initial).toBe(42);
	expect(initialForwarded).toBe(24);
});
