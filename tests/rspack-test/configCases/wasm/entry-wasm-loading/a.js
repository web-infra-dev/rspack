it("should load wasm with output.wasmLoading when the entry does not set it", async () => {
	const before = fetch.calls.length;
	const { run } = await import("./module");
	expect(run()).toBe(42);
	expect(fetch.calls.length).toBe(before);
});
