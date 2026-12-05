import { value } from "./barrel.js";

it("should keep the imports of a barrel that resolves a name through several star re-exports of unknown exports", () => {
	expect(value).toBe(42);
});
