const neverCalled = () => import("lazy-pkg");

it("should provide a package that is only reached by a lazy dynamic import", async () => {
	expect(neverCalled).toBeTypeOf("function");
	await __webpack_init_sharing__("default");
	expect(__webpack_share_scopes__.default["lazy-pkg"]["1.2.3"]).toBeTypeOf("object");
});
