import * as properties from "./properties";
import * as nested from "./nested";
import * as both from "./both.json";
import * as mixed from "./mixed";
import * as computed from "./computed.json";
import * as data from "./data.json";
import * as esm from "./esm";
import * as flagged from "./flagged";
import * as partialData from "./partial.json";
import * as partial from "./partial.js";

it("should keep the exports of a CommonJS module when `default` is destructured", () => {
	const { default: lib } = properties;

	expect(lib.greet("Ann")).toBe("hi Ann");
});

it("should keep the exports of a CommonJS module in a pattern nested in `default`", () => {
	const {
		default: { greet }
	} = nested;

	expect(greet("Ann")).toBe("hi Ann");
});

it("should keep the exports of a CommonJS module when `default` is destructured with other names", () => {
	const { greet, default: lib } = mixed;

	expect(greet("Ann")).toBe("hi Ann");
	expect(lib.leave("Ann")).toBe("bye Ann");
});

it("should keep the values of a JSON module when `default` is destructured", () => {
	const { default: json } = data;

	expect(json.name).toBe("Ann");
});

it("should still tree-shake an ES module when `default` is destructured", () => {
	const { default: value } = esm;

	expect(value).toBe("default");
	expect(esm.unusedUsed).toBe(false);
});

it("should only keep the exports that are destructured from `default`", () => {
	const { greet: outer, default: { greet } } = partial;
	const { name: outerName, default: { name, nested: { age } } } = partialData;
	const { default: lib } = flagged;

	expect([outer("Ann"), greet("Ann")]).toEqual(["hi Ann", "hi Ann"]);
	expect([outerName, name, age]).toEqual(["Ann", "Ann", 42]);
	expect(lib.greet("Ann")).toBe("hi Ann");

	const source = require("fs").readFileSync(__filename, "utf-8");
	expect(source).not.toMatch(/unused[-]marker/);
});

it("should keep the side effects of a computed key", () => {
	let count = 0;
	const {
		default: {
			[(count++ && false) || "firstName"]: firstName,
			nested: { [(count++ && false) || "lastName"]: lastName }
		}
	} = computed;

	expect([firstName, lastName, count]).toEqual(["Ann", "Lee", 2]);
});

it("should read a computed key that is also replaced by another plugin", () => {
	const { default: { [true ? "firstName" : "name"]: firstName } } = computed;

	expect(firstName).toBe("Ann");
});

it("should read the same key directly and through `default`", () => {
	let count = 0;
	const { default: { [(count++ && false) || "firstName"]: name }, firstName } = both;

	expect([name, firstName, both.lastName, count]).toEqual(["Ann", "Ann", "Lee", 1]);
});
