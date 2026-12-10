import value from "./value.js?query#fragment";
import escapedQuery from "./value.js?escaped=he\0llo#fragment";
import loaderQuery from "./value.js?loader-query";

it("passes options to a loader with a hash in its absolute path", () => {
	expect(value).toEqual({
		greeting: "hello",
		ident: "greeting\0options",
		query: "?query",
		fragment: "#fragment"
	});
});

it("matches the decoded query and exposes it to the loader", () => {
	expect(escapedQuery).toEqual({
		greeting: "hello",
		ident: "greeting\0options",
		query: "?escaped=hello",
		fragment: "#fragment"
	});
});

it("resolves an escaped loader path together with its query", () => {
	expect(loaderQuery).toEqual({
		greeting: "from-request",
		ident: null,
		query: "?loader-query",
		fragment: ""
	});
});
