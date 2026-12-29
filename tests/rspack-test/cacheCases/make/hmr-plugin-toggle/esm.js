export function esm() {
	if (import.meta.webpackHot) {
		import.meta.webpackHot.decline("./leaf");
	}
}
