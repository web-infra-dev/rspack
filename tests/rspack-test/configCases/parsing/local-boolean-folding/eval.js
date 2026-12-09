export function readAfterEval() {
	let flag = false;
	enable();
	return flag ? "written" : "initial";

	function enable() {
		eval("flag = true");
	}
}
