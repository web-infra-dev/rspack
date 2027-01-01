import { enabled, isDisabled } from "./flags";

it("should resolve an imported binding in the condition of a require", () => {
	expect(require(enabled ? "./a" : "./b")).toBe("a");
	expect(require(isDisabled() ? "./a" : "./b")).toBe("b");
});

it("should resolve a require in the condition of a require", () => {
	expect(require(require("./flag.cjs") ? "./a" : "./b")).toBe("a");
});

it("should resolve nested conditions of a require", () => {
	expect(require(isDisabled() ? "./a" : enabled ? "./b" : "./c")).toBe("b");
	expect(require(true ? (isDisabled() ? "./a" : "./c") : "./b")).toBe("c");
});

it("should resolve an imported binding in the condition of require.resolve", () => {
	expect(require.resolve(enabled ? "./a" : "./b")).toBe(require.resolve("./a"));
});
