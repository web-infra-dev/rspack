export function readAcrossVarInitialization() {
	const before = read();
	var flag = false;
	return [before, read()];

	function read() {
		return flag === false ? "initialized" : "uninitialized";
	}
}

export function readAfterDestructuring() {
	let flag = false;
	function enable() {
		({ flag } = { flag: true });
	}
	enable();
	return flag ? "written" : "initial";
}

export function readAfterVarRedeclaration() {
	var flag = false;
	{
		var flag = true;
	}
	return flag ? "redeclared" : "initial";
}

export function readConditionallyInitialized(initialize) {
	if (initialize) {
		var flag = true;
	}
	return flag ? "initialized" : "uninitialized";
}

export function readAfterLoopWrite() {
	let flag = false;
	const seen = [];
	for (let i = 0; i < 2; i++) {
		if (flag) seen.push(i);
		flag = true;
	}
	return seen;
}

export function readLoopAssignment() {
	let flag = false;
	const seen = [];
	for (flag of [true, false, true]) {
		if (flag) seen.push("on");
		else seen.push("off");
	}
	return seen;
}

export function readAcrossLetInitialization() {
	let before;
	try {
		before = read();
	} catch (error) {
		before = error.name;
	}
	let a = true;
	return [before, read()];

	function read() {
		if (a) return "initialized";
		return "false";
	}
}
