export function plain() {
	return this;
}
export function usesThis() {
	return this;
}
usesThis.marker = 1;
export function free() {
	return 1;
}
