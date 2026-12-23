it("should expose hoisted exports to a callback during initialization", () => {
	globalThis.readSeed = () => require("./callback").seed();
	try {
		expect(require("./callback").answer).toBe(42);
	} finally {
		delete globalThis.readSeed;
	}
});

it("should keep initialized exports in the cache when a second require rethrows", () => {
	expect(() => require("./api")).toThrow("initialization failed");
	expect(() => require("./api")).toThrow("initialization failed");
	expect(require.cache[require.resolve("./api")].exports.answer).toBe(42);
});
