import withOptions from "./value.js?options";
import withOptionsAndFragment from "./value.js?options-and-fragment";
import reimported from "./value.js";
import matched from "./value.js?match-resource";

it("resolves a configured loader with options in a path containing a hash", () => {
	expect(withOptions).toBe("hello");
});

it("preserves a configured loader fragment after replacing the query", () => {
	expect(withOptionsAndFragment).toBe("hello#fragment");
});

it("imports this.resource from a path containing a hash", () => {
	expect(reimported).toBe("value");
});

it("uses this.resource from a path containing a hash as a match resource", () => {
	expect(matched).toBe("matched virtual resource");
});
