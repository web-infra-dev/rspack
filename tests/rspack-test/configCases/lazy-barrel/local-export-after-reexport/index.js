import { value } from "./barrel.js";

it("should not build a re-export nobody asked for when a local export is requested later", () => {
	expect(value()).toBe("local");
});
