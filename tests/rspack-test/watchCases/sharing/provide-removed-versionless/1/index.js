it("should drop the provided module once it is no longer imported", async () => {
	await __webpack_init_sharing__("default");
	expect(__webpack_share_scopes__.default["no-version-pkg"]).toBeUndefined();
});
