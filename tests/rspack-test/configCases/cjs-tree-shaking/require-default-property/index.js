it("should keep the default property read from a require binding", () => {
	const config = require("./module?member");
	expect(config.default.port).toBe(80);
	expect(config.usedExports).toEqual(["default", "usedExports"]);
});

it("should keep the default property called through a require binding", () => {
	const config = require("./module?call");
	expect(config.default.getPort()).toBe(80);
});

it("should keep the default property in nested destructuring", () => {
	const {
		default: { port },
		usedExports,
	} = require("./module?destructuring");
	expect(port).toBe(80);
	expect(usedExports).toEqual(["default", "usedExports"]);
});

it("should keep the default property when destructuring a require binding", () => {
	const config = require("./module?binding-destructuring");
	const {
		default: { port },
	} = config;
	expect(port).toBe(80);
});

it("should keep the default property read from a require context", () => {
	const name = "a";
	const config = require(`./context/${name}.js`);
	expect(config.default.port).toBe(80);
	expect(config.usedExports).toEqual(["default", "usedExports"]);
});

it("should keep the default property of a json module", () => {
	const data = require("./data.json");
	expect(data.default.port).toBe(80);
});

it("should keep the default property of flagged, reexported and esm modules", () => {
	const flagged = require("./flagged");
	const reexported = require("./reexport");
	const esm = require("./esm.mjs");
	expect(flagged.default.port).toBe(80);
	expect(reexported.default.port).toBe(80);
	expect(esm.default.port).toBe(80);
});

it("should resolve the default import of import.meta.glob to module.exports", () => {
	const modules = import.meta.glob("./glob/*.js", {
		eager: true,
		import: "default",
	});
	expect(modules["./glob/a.js"]).toEqual({ port: 80, name: "glob" });
});
