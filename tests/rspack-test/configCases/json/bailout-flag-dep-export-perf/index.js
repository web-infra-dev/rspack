export * from './data.json';
export { depth_1 as renamed } from './reexport';

it("should compile and run", () => {
	expect(__webpack_exports_info__.depth_1.provideInfo).toBe(true)
	expect(__webpack_exports_info__._depth_1.provideInfo).toBe(true)
	expect(__webpack_exports_info__.__depth_1.provideInfo).toBe(true)

	expect(__webpack_exports_info__.depth_1.depth_2.provideInfo).toBe(true)
	expect(__webpack_exports_info__._depth_1._depth_2._depth_3._depth_4.provideInfo).toBe(true)
	expect(__webpack_exports_info__.__depth_1[0].__depth_3[0].__depth_5.provideInfo).toBe(true)
});

it("should preserve nested export info through a renamed star re-export", () => {
	expect(__webpack_exports_info__.renamed.depth_2.depth_3.provideInfo).toBe(true);
	expect(__webpack_exports_info__.renamed.depth_2.missing.provideInfo).toBe(false);
});
