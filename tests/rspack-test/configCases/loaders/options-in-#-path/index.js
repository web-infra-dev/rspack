import value from "./value.js?query#fragment";

it("passes options to a loader with a hash in its absolute path", () => {
	expect(value).toEqual({
		greeting: "hello",
		query: "?query",
		fragment: "#fragment"
	});
});
