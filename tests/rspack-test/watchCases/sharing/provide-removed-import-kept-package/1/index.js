it("should drop the provided package once its import is removed, even though it is still on disk", async () => {
	await __webpack_init_sharing__("default");
	expect(__webpack_share_scopes__.default["kept-pkg"]).toBeUndefined();
});
