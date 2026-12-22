import values from "!!./loader.mjs!./placeholder.txt";

it("should wait for overlapping activations of the same barrel", () => {
	expect(values).toEqual(["foo", "bar"]);
});
