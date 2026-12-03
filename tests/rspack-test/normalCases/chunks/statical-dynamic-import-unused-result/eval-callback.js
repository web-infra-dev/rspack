export function loadWithEvalCallback() {
	return import("./used?13").then(function () {
		return eval("arguments[0]");
	});
}
