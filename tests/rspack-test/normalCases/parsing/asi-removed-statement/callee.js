export function callee() {
	return this === undefined ? "ran" : "called with this";
}
