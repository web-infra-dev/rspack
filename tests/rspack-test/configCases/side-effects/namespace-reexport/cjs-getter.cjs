globalThis.__cjsTopLevelEvaluated = true;

Object.defineProperty(module.exports, "value", {
	enumerable: true,
	get() {
		globalThis.__cjsGetterCount = (globalThis.__cjsGetterCount || 0) + 1;
		return 10;
	}
});
