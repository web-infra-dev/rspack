import value from "!!./loader.mjs!./placeholder.txt";

it("should finish importModule when a built barrel activates a re-export late", () => {
	expect(value).toEqual({ entry: "barfoo", late: "baz" });
});
