import value from "./cycle-a";
import varValue from "./cyclic-var";

export function readDefault() {
	return value;
}

export function readVarDefault() {
	return varValue;
}
