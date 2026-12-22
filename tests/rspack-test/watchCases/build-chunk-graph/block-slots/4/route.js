export const value = 1;

export const load = () => Promise.all([
	import(/* webpackChunkName: "first" */ "./x"),
	import(/* webpackChunkName: "second" */ "./a")
]);
