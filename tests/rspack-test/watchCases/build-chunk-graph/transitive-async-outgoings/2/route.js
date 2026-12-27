export { value } from "./leaf";

export const load = () =>
	import(
		/* webpackChunkName: "lazy", webpackPrefetch: 1 */ "./lazy"
	);

export const loadSecond = () =>
	import(
		/* webpackChunkName: "lazy", webpackPrefetch: 3 */ "./lazy-second"
	);
