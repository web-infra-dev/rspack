export const fn = () => "fn";
export const object = {
	value: "value",
	receiver() {
		return this;
	}
};
export function receiver() {
	return this;
}
export function few() {
	return this;
}
export let live = 0;
export const increment = () => {
	live++;
};
export default class Lib {
	name = "lib";
}
