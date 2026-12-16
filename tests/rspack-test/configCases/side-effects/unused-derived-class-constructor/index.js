import { used } from "./classes";

it("should omit the superclass module of an unused derived class with a constructor", () => {
	expect(used()).toBe("used");
	expect(__webpack_modules__["./classes.js"]).toBeDefined();
	expect(__webpack_modules__["./base.js"]).toBeUndefined();
});
