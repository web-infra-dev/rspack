import value, { a, a as alias } from "./module.mjs";
import * as ns from "./module.mjs";

try {
	a = 2;
} catch {}

alias++;
[value] = [1];
for (ns of []) {}
