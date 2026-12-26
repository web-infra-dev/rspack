import * as direct from "./barrel";
import * as nested from "./nested-barrel";

it("should keep dynamic star reexports on the namespace object", () => {
	expect(Object.keys(direct).sort()).toEqual(["a", "own"]);
	const key = ["a"][0];
	expect(direct[key]).toBe(1);
});

it("should keep dynamic star reexports through multiple barrels", () => {
	expect(Object.keys(nested)).toEqual(["b"]);
	const key = ["b"][0];
	expect(nested[key]).toBe(3);
});
