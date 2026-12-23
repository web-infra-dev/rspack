import * as first from "./first";
import { half, sum } from "./last";
import * as nested from "./nested";

it("should build a module that has an export * from itself", () => {
	expect(first.half(first.sum(1, 3))).toBe(2);
	expect(half(sum(1, 3))).toBe(2);
});

it("should list the exports of a module that has an export * from itself", () => {
	expect(Object.keys(first).sort()).toEqual(["half", "sum"]);
	expect(Object.keys(nested).sort()).toEqual(["half", "own", "sum"]);
});
