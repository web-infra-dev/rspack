export const value = 1;
export const load = () => Promise.all([
	import(/* webpackChunkName: "first" */ "./a"),
	import(/* webpackChunkName: "second" */ "./b")
]);
