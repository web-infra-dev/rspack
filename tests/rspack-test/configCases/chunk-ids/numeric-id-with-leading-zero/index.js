it("should only load CSS for the chunk with the leading zero", async () => {
	const { value } = await import(/* webpackChunkName: "5" */ "./chunk");
	expect(value).toBe(42);
	expect(document.getElementsByTagName("link")).toHaveLength(0);

	await import(/* webpackChunkName: "05" */ "./style.css");
	expect(document.getElementsByTagName("link")).toHaveLength(1);
});
