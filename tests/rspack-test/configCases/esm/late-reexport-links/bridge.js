export { item as first, item as second, group } from "./barrel";
export { loop } from "./index";
export { ambiguous } from "./mixed.cjs";
export const local = 1;

it("sees an unknown property directly on the conflicting CommonJS export", () => {
	expect(__webpack_exports_info__.ambiguous.missing.provideInfo).toBeNull();
});
