import * as ns from "./reexport.js";

const { value } = await ns;
const copy = { ...ns };

it("should require a re-exported CommonJS module before its namespace is read", () => {
	expect(value).toBe(42);
	expect(copy).toEqual({ then: "not callable", value: 42 });
});
