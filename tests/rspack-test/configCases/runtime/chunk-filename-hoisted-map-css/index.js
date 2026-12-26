it("should load CSS chunks through the hoisted chunk filename map", async () => {
	await Promise.all([
		import(/* webpackChunkName: "style-a" */ "./a.css"),
		import(/* webpackChunkName: "style-b" */ "./b.css")
	]);
});
