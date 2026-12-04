import unused from "./unused";
import effect from "./effect";

let topLevelLet = false;
var topLevelVar = false;
if (topLevelLet || topLevelVar) {
	throw new Error(unused);
}
if (topLevelVar) {
	throw new Error(effect);
}

export function render(isOpen) {
	let show = false;
	if (DESKTOP) {
		show = true;
	}
	if (isOpen() && show) {
		throw new Error(unused);
	}
	const showShortcut = false;
	var showPanel = false;
	return [
		show && unused,
		showShortcut ? unused : null,
		showPanel ? unused : null
	];
}
