import * as leafInlined from "./leaf-inlined";
import { inlinedSub, sideEffectVal } from "./reexport-inlined";

export function readInlined() {
	return `${leafInlined.live + leafInlined.inlined}:${leafInlined.text.toUpperCase()}`;
}

export function readReexportInlined() {
	return `${sideEffectVal + inlinedSub.inlined}:${inlinedSub.text.toUpperCase()}`;
}

export function deadCall() {
	return leafInlined.inlined();
}

export function deadReexportCall() {
	return inlinedSub.inlined();
}
