it("should be able to consume package self referencing", async () => {
	const result = await import("my-middleware");
	expect(result.m()).toBe("ABA");
});

it("reuses the same consumer for a wildcard dependency and a package self-reference", () => {
	const consumers = __STATS__.modules.filter(module =>
		module.name?.startsWith("consume shared module (default) my-module/a@")
	);
	expect(consumers).toHaveLength(1);
});
