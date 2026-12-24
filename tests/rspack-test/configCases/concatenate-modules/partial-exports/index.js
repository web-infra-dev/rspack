it("should expose initialized exports when requiring a failed module again", () => {
	expect(() => require("./api")).toThrow("initialization failed");
	expect(require("./api").answer).toBe(42);
});
