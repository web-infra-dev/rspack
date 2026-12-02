it("reads the used exports of awaited imports", async () => {
	const [a, b, withThen] = await Promise.all([
		import(/* webpackChunkName: "first" */ "./values.js?first"),
		import(/* webpackChunkName: "second" */ "./values.js?second"),
		import("./then-value.js")
	]);
	expect([a.longValueName, b.otherLongValue, withThen.longValueName]).toEqual([21, 7, 21]);
});
