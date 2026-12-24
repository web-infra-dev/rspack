export { foo, ns } from "./bridge";

it("refreshes nested exports when the star source changes and switches back", () => {
	const named = [undefined, true, false, undefined];
	const namespace = [null, true, false, null];
	expect(__webpack_exports_info__.foo.answer.provideInfo).toBe(named[WATCH_STEP]);
	expect(__webpack_exports_info__.ns.foo.answer.provideInfo).toBe(namespace[WATCH_STEP]);
});
