import value from "kept-pkg";

it("should provide a package while it is imported", async () => {
	expect(value).toBe("kept-pkg");
	await __webpack_init_sharing__("default");
	expect(__webpack_share_scopes__.default["kept-pkg"]["1.2.3"]).toBeTypeOf("object");
});
