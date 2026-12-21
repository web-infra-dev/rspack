it("tracks only the concatenated remote consumer belonging to entry a", () => {
	const load = () => import("./page-a");
	expect(typeof load).toBe("function");
	const loading = __webpack_require__.remotesLoadingData;
	const remote = Object.keys(loading.moduleIdToRemoteDataMapping)[0];
	const parentMap = loading.cache.moduleIdToParentModuleIds;
	const consumers = parentMap[remote];
	expect(consumers).toHaveLength(1);
	expect(parentMap[consumers[0]]).toEqual([module.id]);
	expect(Object.keys(parentMap)).toHaveLength(2);
});
