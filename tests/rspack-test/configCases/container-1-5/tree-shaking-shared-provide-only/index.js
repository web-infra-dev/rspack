it("should honor a relative runtime plugin alias even when the file exists", () => {
	expect(__webpack_require__.federation.initOptions.plugins[0].name).toBe(
		"proxy-shared-asset"
	);
});

it("should generate tree shaking shared fallback for provide-only shared modules", () => {
	const fallbacks =
		__webpack_require__.federation.sharedFallback["provided-only"];

	expect(fallbacks).toBeTruthy();
	expect(fallbacks.map(([, version]) => version)).toEqual(["2.3.4"]);

	const [entry, , globalName] = fallbacks[0];
	const container = eval("require")(`./${entry}`)[globalName];
	expect(container.get()().value).toBe("provided-only");
});

it("should use configured version for local provide-only shared fallbacks", () => {
	const fallbacks =
		__webpack_require__.federation.sharedFallback["provided_only"];

	expect(fallbacks).toBeTruthy();
	expect(fallbacks.map(([, version]) => version)).toEqual(["2.3.4"]);

	const [entry, , globalName] = fallbacks[0];
	const container = eval("require")(`./${entry}`)[globalName];
	expect(container.get()().value).toBe("local-provided");
});
