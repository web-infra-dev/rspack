export { first, second, group, local, loop, ambiguous } from "./bridge";
export { self } from "./index";

it("refreshes both aliases when a star exposes a nested export in a later round", () => {
	expect(__webpack_exports_info__.first.answer.provideInfo).toBe(true);
	expect(__webpack_exports_info__.second.missing.provideInfo).toBe(false);
	expect(__webpack_exports_info__.group.item.answer.provideInfo).toBe(true);
	expect(__webpack_exports_info__.local.provideInfo).toBe(true);
});

it("stops at cycles and revisited names after a conflicting target", () => {
	expect(__webpack_exports_info__.self.missing.provideInfo).toBeUndefined();
	expect(__webpack_exports_info__.loop.provideInfo).toBe(true);
	expect(__webpack_exports_info__.loop.missing.provideInfo).toBeUndefined();
	expect(__webpack_exports_info__.ambiguous.missing.provideInfo).toBeUndefined();
});
