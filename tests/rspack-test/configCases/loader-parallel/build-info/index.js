it("should run the loader in a worker", () => {
	expect(require("./lib.js")).toBe(true);
	expect(require("./interleaved.js")).toBe(true);
	expect(require("./worker-only.js")).toBe(true);
});
