export const enabled = Date.now() > 0;
export function isDisabled() {
	return !enabled;
}
