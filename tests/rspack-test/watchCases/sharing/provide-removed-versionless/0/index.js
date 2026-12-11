import value from "no-version-pkg";

it("should provide a package that declares no version", async () => {
	expect(value).toBe("no-version-pkg");
	await __webpack_init_sharing__("default");
	expect(__webpack_share_scopes__.default["no-version-pkg"]).toBeTypeOf("object");
});
