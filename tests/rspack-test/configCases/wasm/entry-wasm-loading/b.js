it("should load wasm with the entry wasmLoading", async () => {
	const before = fetch.calls.length;
	const { run } = await import("./module");
	expect(run()).toBe(42);
	expect(fetch.calls.length).toBeGreaterThan(before);
});
