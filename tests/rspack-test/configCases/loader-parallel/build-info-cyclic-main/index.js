it("should keep cyclic buildInfo on main-thread-only modules when an unrelated parallel rule is configured", () => {
	expect(require("./main-only.js")).toBe("main-only");
	expect(require("./main-loader-only.js")).toBe("main-loader-only");
	expect(require("./parallel.js")).toBe(true);
});
