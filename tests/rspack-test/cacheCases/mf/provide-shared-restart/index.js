it("should register the bare shared provider on cold and warm builds", async () => {
	expect(require("./unrelated")).toBe(COMPILER_INDEX);
	await __webpack_init_sharing__("default");
	const provider = __webpack_share_scopes__.default["shared-value"]?.["1.2.3"];
	expect(provider).toBeDefined();
	const factory = await provider.get();
	const shared = require("shared-value");
	expect(shared.name).toBe("shared-value");
	expect(factory()).toBe(shared);

	if (COMPILER_INDEX === 0) await NEXT_START();
});
