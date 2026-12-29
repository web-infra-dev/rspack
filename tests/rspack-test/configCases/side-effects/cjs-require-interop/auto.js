import { forwarded } from "./bridge.js";

export function formatFromAuto(text) {
	return forwarded.default(text);
}
