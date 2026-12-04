export function readAfterEval() {
	let flag = false;
	eval("flag = true");
	return flag ? "written" : "initial";
}
