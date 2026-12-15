export function destructured() {
	return "orig";
}
[destructured] = [
	function () {
		return this;
	}
];
export function forOf() {
	return "orig";
}
for (forOf of [
	function () {
		return this;
	}
]);
export function nested() {
	return "orig";
}
export function replaceNested() {
	nested = function () {
		return this;
	};
}
export function computedKey() {
	return Object.keys({ [this]: 1 })[0];
}
export function classBody() {
	class A {
		static self = this;
	}
	return A.self === A;
}
