it("should run asset path callbacks during module hashing for each chunk", async () => {
	const [a, b] = await Promise.all([import("./a"), import("./b")]);
	const urls = [
		`output-${EXPECTED_HASH_CALLS}.svg`,
		`rule-${EXPECTED_HASH_CALLS}.svg`,
		`/public-${EXPECTED_HASH_CALLS}/asset.svg`
	];
	expect(a).toMatchObject({ name: "a", urls });
	expect(b).toMatchObject({ name: "b", urls });
});
