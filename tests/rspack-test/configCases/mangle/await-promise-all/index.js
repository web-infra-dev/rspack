it("reads the used exports of awaited imports", async () => {
	const [a, b, withThen] = await Promise.all([
		import(/* webpackChunkName: "first" */ "./values.js?first"),
		import(/* webpackChunkName: "second" */ "./values.js?second"),
		import("./then-value.js")
	]);
	expect([a.longValueName, b.otherLongValue, withThen.longValueName]).toEqual([21, 7, 21]);
});

it("reads the used exports in the fulfillment callback", async () => {
	const values = await Promise.all([
		import(/* webpackChunkName: "then-first" */ "./values.js?then-first"),
		import(/* webpackChunkName: "then-second" */ "./values.js?then-second"),
		import("./thenable.js")
	]).then(([a, b, thenable]) => [a.longValueName, b.otherLongValue, thenable.longValueName]);
	expect(values).toEqual([21, 7, 42]);
});
