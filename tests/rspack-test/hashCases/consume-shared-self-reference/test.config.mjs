/** @type {import('@rspack/test-tools').THashCaseConfig} */
export default {
	validate(stats) {
		const [wildcardHash, selfReferenceHash] = stats.stats.map(({ compilation }) => {
			const consumers = Array.from(compilation.modules).filter(
				module => module.type === "consume-shared-module"
			);
			expect(consumers).toHaveLength(1);
			return compilation.chunkGraph.getModuleHash(consumers[0], "main");
		});
		expect(wildcardHash).toBeTruthy();
		expect(selfReferenceHash).toBe(wildcardHash);
	}
};
