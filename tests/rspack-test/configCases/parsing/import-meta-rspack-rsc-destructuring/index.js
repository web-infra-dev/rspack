const { rspackRsc } = import.meta;

it("should expose the RSC helper through destructuring", () => {
	expect(typeof rspackRsc.loadCss).toBe("function");
});
