export function usedFn() {
	return 42;
}

export function deadFn() {
	return "dead";
}

export function deadHelper() {
	return x => x;
}

export const deadFnUsed = __webpack_exports_info__.deadFn.used;
export const deadHelperUsed = __webpack_exports_info__.deadHelper.used;
