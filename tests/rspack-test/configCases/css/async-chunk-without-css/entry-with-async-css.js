import "./initial.css";

it("should load async CSS chunk while skipping initial CSS chunk in matcher", async () => {
	const [jsOnly, withCss] = await Promise.all([
		import(/* webpackChunkName: "async-js-only" */ "./async-js-only.js"),
		import(/* webpackChunkName: "async-with-css" */ "./async-with-css.js")
	]);
	expect(jsOnly.answer).toBe(42);
	expect(withCss.styled).toBe(true);
});
