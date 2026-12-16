function evaluated() {
	return "evaluated";
}

export function withEval() {
	if (DEBUG) evaluated();
	return eval("evaluated()");
}
