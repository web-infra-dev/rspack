import * as ns from "./unused-mod";

export const unused = class ns {
	static get value() {
		globalThis.__shadowedClassGetterCalled =
			(globalThis.__shadowedClassGetterCalled || 0) + 1;
		return 1;
	}
	static x = ns.value;
};

export const keepShadowAlive = "alive";
