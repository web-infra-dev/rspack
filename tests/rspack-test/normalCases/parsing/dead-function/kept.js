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
