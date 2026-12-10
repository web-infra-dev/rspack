export function mapped() {
	if (false) throw new Error("unreachable code in a module factory");
	return globalThis.__factoryFixtureValue;
}

export const text = "中文";
