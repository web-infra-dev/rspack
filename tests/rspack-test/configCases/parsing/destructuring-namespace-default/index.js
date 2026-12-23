import * as properties from "./properties";
import * as nested from "./nested";
import * as mixed from "./mixed";
import * as data from "./data.json";
import * as esm from "./esm";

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
