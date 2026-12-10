import value from "./value.js?query#fragment";
import literalHash from "./value.js?query\0#hash#fragment#tail";
import withLoader from "./value.js?with-loader#fragment";
import rewrittenResource from "./value\u200b.js?rewrite#fragment";
import reassignedResource from "./value.js?round-trip=a\0\0b#fragment";
import nulBeforeFragment from "./value.js?trailing-nul=a\0\0#fragment";
import matchedResource from "matched.js?trailing-nul=a\0\0#fragment!=!./value.js?query#fragment";

it("imports this.resource from a path containing a hash", () => {
	expect(value).toEqual({ query: "?query", fragment: "#fragment" });
});

it("preserves a literal hash in the query and a separate fragment", () => {
	expect(literalHash).toEqual({
		query: "?query#hash",
		fragment: "#fragment#tail"
	});
});

it("imports remainingRequest with a NUL and a hash in the loader ident", () => {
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

it("preserves a literal NUL when a loader reassigns this.resource", () => {
	expect(reassignedResource).toEqual({
		query: "?round-trip=a\0b",
		fragment: "#fragment"
	});
});

it("preserves a real fragment immediately after a literal NUL", () => {
	expect(nulBeforeFragment).toEqual({
		query: "?trailing-nul=a\0",
		fragment: "#fragment"
	});
	expect(matchedResource).toEqual({
		query: "?query",
		fragment: "#fragment",
		marker: "matched the resource fragment"
	});
});
