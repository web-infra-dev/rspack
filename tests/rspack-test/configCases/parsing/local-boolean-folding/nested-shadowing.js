import unused from "./unused";

let a = true;

function boo() {
	let a = false;
	if (a) throw new Error(unused);
}

boo();
if (!a) throw new Error(unused);

export function readParameter(a) {
	if (a) return "true";
	return "false";
}

export function checkBlockShadowing() {
	let a = false;
	{
		let a = false;
		a = true;
		if (!a) throw new Error("shadowed binding was not updated");
	}
	if (a) throw new Error(unused);
}

export function checkClosureShadowing() {
	let a = false;
	function writeInner() {
		let a = false;
		a = true;
		if (!a) throw new Error("inner binding was not updated");
	}
	writeInner();
	if (a) throw new Error(unused);
}

export function checkUnreachableClosureWrite() {
	let a = false;
	if (false) {
		function writeOuter() {
			a = true;
		}
		writeOuter();
	}
	if (a) throw new Error(unused);
}
