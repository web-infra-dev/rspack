import "./initial.css";

it("should dynamically import JS-only async chunk without CSS loading runtime", async () => {
	const mod = await import(
		/* webpackChunkName: "async-js-only", webpackPrefetch: true */ "./async-js-only.js"
	);
	expect(mod.answer).toBe(42);
});
