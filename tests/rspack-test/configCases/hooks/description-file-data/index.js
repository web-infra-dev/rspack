import value from "data:text/javascript,export default 42";

it("should preserve the resolved resource", () => {
	expect(value).toBe(42);
});
