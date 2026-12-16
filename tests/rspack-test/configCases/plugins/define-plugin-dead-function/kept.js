function shared() {
	return "shared";
}

export function keep() {
	if (DEBUG) shared();
	return shared();
}

export function exported() {
	return "exported";
}

export function exportedOnlyInDeadCode() {
	if (DEBUG) exported();
	return "dead";
}

function helper() {
	return "helper";
}

export function viaDefine() {
	if (DEBUG) helper();
	return RUN;
}

function shadowedHelper() {
	return "shadowed";
}

export function shadow(DEBUG) {
	if (DEBUG) return shadowedHelper();
	return "none";
}
