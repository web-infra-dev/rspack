import value from "./value.js?query#fragment";
import literalHash from "./value.js?query\0#hash#fragment#tail";
import withLoader from "./value.js?with-loader#fragment";
import rewrittenResource from "./value\u200b.js?rewrite#fragment";

it("imports this.resource from a path containing a hash", () => {
	expect(value).toEqual({ query: "?query", fragment: "#fragment" });
});

it("preserves a literal hash in the query and a separate fragment", () => {
	expect(literalHash).toEqual({
		query: "?query#hash",
		fragment: "#fragment#tail"
	});
});

it("imports remainingRequest with an inline loader from a path containing a hash", () => {
	expect(withLoader).toEqual({
		query: "?with-loader",
		fragment: "#fragment",
		marker: "inline loader ran"
	});
});

it("round-trips a resource rewritten by a loader", () => {
	expect(rewrittenResource).toEqual({
		query: "?rewritten",
		fragment: "#fragment",
		marker: "literal filename"
	});
});
