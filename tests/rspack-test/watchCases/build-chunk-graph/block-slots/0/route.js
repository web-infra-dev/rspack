export const value = 0;
export const load = () => Promise.all([
	import(/* webpackChunkName: "first" */ "./a"),
	import(/* webpackChunkName: "second" */ "./b")
]);
