import value from "./value.js?query#fragment";
import literalHash from "./value.js?query\0#hash#fragment#tail";
import withLoader from "./value.js?with-loader#fragment";
import rewrittenResource from "./value\u200b.js?rewrite#fragment";
import zeroWidthSpace from "./value.js?zero-width-space";
import reassignedResource from "./value.js?round-trip=a\0\0b#fragment";
import nulBeforeFragment from "./value.js?trailing-nul=a\0\0#fragment";
import matchedResource from "matched.js?trailing-nul=a\0\0#fragment!=!./value.js?query#fragment";
import resolvedResources from "./value.js?resolve-round-trip=a\0#b\0\0#fragment";
import externalResolution from "resolver-round-trip";

it("imports this.resource from a path containing a hash", () => {
	expect(value).toEqual({ query: "?query", fragment: "#fragment" });
});

it("preserves a literal hash in the query and a separate fragment", () => {
	expect(literalHash).toEqual({
		query: "?query#hash",
		fragment: "#fragment#tail"
	});
});

it("imports remainingRequest after escaping a literal NUL in the loader ident", () => {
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

it("preserves a zero-width space before a fragment when reassigning this.resource", () => {
	expect(zeroWidthSpace).toEqual({ query: "?v=a\u200b", fragment: "#part" });
});

it("parses a NUL escape when a loader reassigns this.resource", () => {
	expect(reassignedResource).toEqual({
		query: "?round-trip=ab",
		fragment: "#fragment"
	});
});

it("parses a literal NUL before a fragment after resolution and in matchResource", () => {
	expect(nulBeforeFragment).toEqual({
		query: "?trailing-nul=a#fragment",
		fragment: ""
	});
	expect(matchedResource).toEqual({
		query: "?query",
		fragment: "#fragment",
		marker: "matched the resource fragment"
	});
});

it("reuses resolver results and the module resource in this.resource and importModule", () => {
	const expected = { query: "?resolve-round-trip=a#b#fragment", fragment: "" };
	expect(resolvedResources).toEqual({
		resolve: { resource: expected, imported: expected },
		getResolve: { resource: expected, imported: expected },
		resolveSync: { resource: expected, imported: expected },
		moduleResource: { resource: expected, imported: expected }
	});
});

it("serializes the same escaped request for both externals resolver forms", () => {
	expect(externalResolution.callback).toBe(externalResolution.promise);
	expect(externalResolution.callback).toMatch(
		/resource-in-\x00#-path[/\\]value\.js\?v=a\x00#b\x00#fragment$/
	);
});
