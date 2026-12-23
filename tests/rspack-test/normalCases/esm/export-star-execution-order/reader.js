import { forwarded, shared, value } from "./index";

const initial = value;
const initialForwarded = forwarded;
const initialShared = shared;

it("should preserve an initialized first path when a later star closes a cycle", () => {
	expect(initial).toBe(42);
	expect(initialForwarded).toBe(24);
	expect(initialShared).toBe(24);
});
