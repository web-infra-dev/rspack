it("should keep the default property read through a require variable", () => {
	const lib = require("./lib?read");
	expect(lib.default.port).toBe(80);
	expect(lib.usedExports).toEqual(["default", "usedExports"]);
});

it("should keep the default property when destructuring require", () => {
	const {
		default: { port },
		usedExports
	} = require("./lib?destructuring");
	expect(port).toBe(80);
	expect(usedExports).toEqual(["default", "usedExports"]);
});

it("should keep the receiver of a method on the default property", () => {
	const lib = require("./lib?call");
	expect(lib.default.getPort()).toBe(80);
	expect(lib.usedExports).toEqual(["default", "usedExports"]);
});

it("should keep the default property of a required JSON module", () => {
	const data = require("./data.json");
	expect(data.default.port).toBe(80);
});

it("should keep the default property in a require context", () => {
	const name = ["a"][0];
	const lib = require(`./dir/${name}.js`);
	expect(lib.default.port).toBe(80);
	expect(lib.usedExports).toEqual(["default", "usedExports"]);
});
