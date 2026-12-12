export const b = 1n;
export const sym = Symbol("s");
export const p = 1;
export const effects = [];

export class C {
	static [Symbol.hasInstance]() {
		effects.push("hasInstance");
		return false;
	}
}
