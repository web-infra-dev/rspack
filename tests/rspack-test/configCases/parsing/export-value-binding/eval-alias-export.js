export let current = URL;
export default current;

export function reset() {
	eval("current = null");
}
