import { createRequire } from "node:module";
import value, { a, a as alias, a as nested, a as target } from "./module.mjs";
import * as ns from "./module.mjs";

try {
	a = 2;
} catch {}

alias++;
[value] = [1];
for (ns of []) {}
const req = (nested = createRequire(import.meta.url));
target = req;
