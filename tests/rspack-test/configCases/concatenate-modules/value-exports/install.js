import { createRequire } from "node:module";
import { initial } from "./initial";

export let current = initial;
export let alias = initial;

export function install() {
	current = createRequire;
	const result = (alias = createRequire);
	return result;
}
