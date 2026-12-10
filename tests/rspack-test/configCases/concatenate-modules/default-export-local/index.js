import data from "./data";
import call from "./fn";
import * as namespace from "./fn";
import snapshot, { live } from "./mutable";
import forwarded, { beforeDefault } from "./cycle-a";
import cyclicVar, { beforeVarDefault } from "./cyclic-var";
import stableLet from "./stable-let";
import stableVar from "./stable-var";
import letSnapshot, { increment } from "./reassigned-let";
import varSnapshot, { live as changedVar } from "./reassigned-var";
import redeclaredSnapshot, { live as redeclaredVar } from "./redeclared-var";
import hoistedSnapshot, { live as hoistedVar } from "./hoisted-var";
import { marker } from "./unused";

const fs = require("fs");

it("reuses stable local bindings after concatenation", () => {
	expect(stableLet.value).toBe("updated");
	expect(stableVar.value).toBe("stable");
	expect(data.calls).toEqual(["left", "right"]);
	expect(call()).toBeUndefined();
	expect(Reflect.apply(namespace.default, namespace, [])).toBe(namespace);
});

it("preserves snapshot and initialization semantics", () => {
	expect(increment()).toBe(2);
	expect(letSnapshot).toBe(1);
	expect(varSnapshot).toBe("initial");
	expect(changedVar).toBe("updated");
	expect(redeclaredSnapshot).toBe("initial");
	expect(redeclaredVar).toBe("updated");
	expect(hoistedSnapshot).toBeUndefined();
	expect(hoistedVar).toBe("initialized");
	expect(snapshot()).toBe("original");
	expect(live()).toBe("updated");
	expect(forwarded.value).toBe("initialized");
	expect(beforeDefault).toBe("ReferenceError");
	expect(cyclicVar).toBe("initialized");
	expect(beforeVarDefault).toBe("ReferenceError");
	expect(marker).toBe("used");
});

it("emits aliases only when the original default binding is needed", () => {
	const source = fs.readFileSync(__filename, "utf8");
	const aliases = new Map(
		source
			.split(/^;\/\/ CONCATENATED MODULE: /m)
			.slice(1)
			.map(section => [
				section.slice(0, section.indexOf("\n")),
				section.includes("/* export" + " default */ const ")
			])
	);
	expect(aliases.get("./data.js")).toBe(false);
	expect(aliases.get("./stable-let.js")).toBe(false);
	expect(aliases.get("./stable-var.js")).toBe(false);
	expect(aliases.get("./reassigned-let.js")).toBe(true);
	expect(aliases.get("./reassigned-var.js")).toBe(true);
	expect(aliases.get("./redeclared-var.js")).toBe(true);
	expect(aliases.get("./hoisted-var.js")).toBe(true);
	expect(aliases.get("./fn.js")).toBe(false);
	expect(aliases.get("./mutable.js")).toBe(true);
	expect(aliases.get("./cycle-a.js")).toBe(true);
	expect(aliases.get("./cyclic-var.js")).toBe(true);
	expect(aliases.get("./unused.js")).toBe(false);
});
