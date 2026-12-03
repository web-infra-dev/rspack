import value from "!!./loader.mjs!./placeholder.txt";

it("should keep the imports of a barrel executed at build time", () => {
	expect(value).toBe("named");
});
