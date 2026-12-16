function early() {
	return "early";
}

function late() {
	return "late";
}

export function guarded(flag) {
	if (flag) return early();
	return late();
}

function chosen() {
	return "chosen";
}

export function constantLive() {
	if (true) return chosen();
	return "never";
}

function fallback() {
	return "fallback";
}

export function nullishLive() {
	return null ?? fallback();
}

export function hoisted() {
	return helper();
	function helper() {
		return "hoisted";
	}
}

function shared() {
	return "shared";
}

export function sharedAfterReturn() {
	return shared();
	shared();
}

function exportedLater() {
	return "exported-later";
}

export { exportedLater };

function inTable() {
	return "table";
}

export const table = { inTable };

function countdown(depth) {
	return depth ? countdown(depth - 1) : "recursive";
}

export function callsRecursive() {
	return countdown(2);
}

export function doWhileContinue() {
	let count = 0;
	do {
		count++;
		if (count < 3) continue;
		else return count;
	} while (require("./present").ok);
	return -1;
}

function afterOneBranch() {
	return require("./present").ok;
}

export function oneBranchReturns(flag) {
	if (flag) return "early";
	else flag = "late";
	return afterOneBranch() && flag;
}
