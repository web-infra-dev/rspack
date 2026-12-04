export const onVnodeBeforeMount = () => "mounted";
export const UnusedVueExport = "unused-vue";

export const VueChecks = {
	usedHook: __webpack_exports_info__.onVnodeBeforeMount.used,
	usedUnusedVueExport: __webpack_exports_info__.UnusedVueExport.used,
};
