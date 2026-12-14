export const value = {};

export function invalidate() {
	import.meta.webpackHot.invalidate();
}
