let a = true;

export function boo() {
	a = false;
	if (a) return "initial";
	return "updated";
}

export function readA() {
	if (a) return "initial";
	return "updated";
}
