it("omits SSR cache metadata from chunks that consume no remotes", () => {
	const load = () => import("./local");
	expect(typeof load).toBe("function");
	const data = __webpack_require__.remotesLoadingData;
	expect(data).toBeTruthy();
	expect(data.moduleIdToRemoteDataMapping).toEqual({});
	expect(data.cache).toBeUndefined();
});
