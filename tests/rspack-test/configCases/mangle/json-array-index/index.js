import list from "./list.json";
import * as namespace from "./list.json?namespace";
import nested from "./nested.json";

it("should read an element of a JSON array", () => {
	expect(list[10]).toBe("k");
});

it("should destructure an element of a JSON array", () => {
	const { default: [, , , , , , , , , , last] } = namespace;
	const { list: [first, , , , , , , , , , { name }] } = nested;

	expect([last, first, name]).toEqual(["k", "a", "k"]);
});
