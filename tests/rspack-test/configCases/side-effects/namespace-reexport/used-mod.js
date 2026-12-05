export function usedFn() {
	return 42;
}

export function deadFn() {
	return "dead";
}

export const deadFnUsed = __webpack_exports_info__.deadFn.used;
