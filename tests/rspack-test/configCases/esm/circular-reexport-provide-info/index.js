export { self } from "./index";
export { a as cycle, ns as renamed, indirect } from "./a";
export { value as direct } from "./conflict.cjs";
export { value as implicit } from "./dynamic.cjs";

it("should stop at circular re-exports without losing unrelated namespace exports", () => {
	expect(__webpack_exports_info__.self.provideInfo).toBe(true);
	expect(__webpack_exports_info__.self.missing.provideInfo).toBeUndefined();
	expect(__webpack_exports_info__.cycle.provideInfo).toBe(true);
	expect(__webpack_exports_info__.cycle.missing.provideInfo).toBeUndefined();
	expect(__webpack_exports_info__.renamed.value.provideInfo).toBe(true);
	expect(__webpack_exports_info__.renamed.missing.provideInfo).toBe(false);
});

it("should detect a revisited name when unwinding a conflicting re-export", () => {
	expect(__webpack_exports_info__.implicit.provideInfo).toBe(true);
	expect(__webpack_exports_info__.implicit.missing.provideInfo).toBeUndefined();
	// Only the extra hop revisits the unresolved name after the targets disagree.
	expect(__webpack_exports_info__.direct.missing.provideInfo).toBeNull();
	expect(__webpack_exports_info__.indirect.missing.provideInfo).toBeUndefined();
});
