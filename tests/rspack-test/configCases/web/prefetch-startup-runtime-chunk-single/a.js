const load = () => import(/* webpackPrefetch: true, webpackChunkName: "a-lazy" */ "./a-lazy");

it("should prefetch the children of its own entry when entries share a runtime chunk", () => {
	expect(load).toBeTypeOf("function");
	const prefetched = document.head._children
		.filter(element => element._type === "link" && element.rel === "prefetch")
		.map(element => element.href);
	expect(prefetched).toEqual(["https://test.cases/path/a-lazy.js"]);
});
