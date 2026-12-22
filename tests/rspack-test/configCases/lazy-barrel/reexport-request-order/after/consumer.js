import { foo } from "./barrel.js";
import { foo as fooNamed } from "./side-effect-named.js";
import { foo as fooStar } from "./side-effect-star.js";

export function read() {
	return [foo(), fooNamed(), fooStar()];
}
