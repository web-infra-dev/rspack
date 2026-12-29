import { value } from "./wrapper.cjs";

it("should keep the require result when the leaf changes its export type", () => {
	expect(value).toBe(require("./leaf.cjs"));
	expect(value.marker).toBe(Number(WATCH_STEP));
});
