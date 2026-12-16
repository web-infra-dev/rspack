import { used } from "./classes";

it("should emit an empty class for each unused superclass", () => {
	expect(used()).toBe(42);
	const source = __webpack_modules__["./classes.js"].toString();
	expect(source.match(/null && \(Base\) \|\| class \{\}/g)).toHaveLength(2);
});
