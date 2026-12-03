it("should compile", async () => {
	const styles = await import("./style.module.css");
	// The real test is in test.config.mjs afterExecute
	expect(styles).toBeTruthy();
});
