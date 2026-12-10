import withOptions from "./value.js?options";
import reimported from "./value.js";

it("resolves a configured loader with options in a path containing a hash", () => {
	expect(withOptions).toBe("hello");
});

it("imports this.resource from a path containing a hash", () => {
	expect(reimported).toBe("value");
});
