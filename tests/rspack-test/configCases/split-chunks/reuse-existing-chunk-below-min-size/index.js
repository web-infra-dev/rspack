it("should reuse existing solo async chunks below minSize without creating extra chunks", async () => {
	const modules = await Promise.all([
		import(/* webpackChunkName: "Base" */ "./base"),
		import(/* webpackChunkName: "Xml" */ "./xml"),
		import(/* webpackChunkName: "VendorShared" */ "pkg/shared"),
		import(/* webpackChunkName: "VendorSolo" */ "pkg/solo"),
		import(/* webpackChunkName: "Vue" */ "./vue"),
		import(/* webpackChunkName: "Php" */ "./php")
	]);

	expect(modules.map(m => m.default)).toEqual([
		"base",
		"xml(base)",
		"vendor-shared",
		"vendor-solo",
		"vue:xml(base):vendor-shared:unreusable",
		"php:xml(base):vendor-shared:unreusable"
	]);
});
