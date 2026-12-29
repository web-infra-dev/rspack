import data from "./data.json";
import * as lib from "./lib";
import * as other from "./other";

it("should keep the names of all patterns in an assignment chain", () => {
	let a, b;
	({ [true ? "a" : "c"]: a } = { b } = lib);

	expect([a, b]).toEqual(["A", "B"]);
});

it("should keep all names when a key in an assignment chain is unknown", () => {
	const key = ["a"].pop();
	let a, b, c;
	({ c } = { [key]: a } = { b } = other);

	expect([a, b, c]).toEqual(["A", "B", "C"]);
});

it("should keep the other properties of `import.meta`", () => {
	const { [true ? "url" : "other"]: url, webpack } = import.meta;

	expect([typeof url, typeof webpack]).toEqual(["string", "number"]);
});

it("should keep the known properties of `import.meta` next to a rest pattern", () => {
	let rest;
	const { url, webpack } = { ...rest } = import.meta;

	expect([typeof url, typeof webpack]).toEqual(["string", "number"]);
});

it("should not evaluate unused properties of a defined object", () => {
	globalThis.definedCalls = 0;
	const { [true ? "a" : "b"]: a } = DEFINED;

	expect([a, globalThis.definedCalls]).toEqual(["A", 0]);
	delete globalThis.definedCalls;
});

it("should tree-shake with a key that depends on the mode", () => {
	const { [process.env.NODE_ENV === "production" ? "firstName" : "lastName"]: name } = data;
	const source = require("fs").readFileSync(__filename, "utf-8");

	expect(name).toBe("Ann");
	expect(source).not.toMatch(/unused[-]marker/);
});
