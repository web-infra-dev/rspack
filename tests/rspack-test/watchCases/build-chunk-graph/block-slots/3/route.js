export const value = 1;

export const load = () => Promise.all([
	import(/* webpackChunkName: "first" */ "./b"),
	import(/* webpackChunkName: "second" */ "./a")
]);
