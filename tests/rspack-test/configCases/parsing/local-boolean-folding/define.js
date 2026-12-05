export function readAfterDefine() {
	let flag = false;
	enable();
	const result = flag ? "written" : "initial";

	function enable() {
		WRITE_FLAG;
	}

	return result;
}
