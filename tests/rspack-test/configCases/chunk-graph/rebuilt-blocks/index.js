it("loads each async block after rebuilding the module", async () => {
	expect(await load()).toEqual(["new", "old", "old"]);
});
