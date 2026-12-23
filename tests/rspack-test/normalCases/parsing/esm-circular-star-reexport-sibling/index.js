import * as barrel from "./barrel";

it("should resolve cyclic star exports through the sibling that provides the binding", () => {
	expect(barrel.a).toBe(1);
	expect(Object.keys(barrel)).toEqual(["a"]);
});
