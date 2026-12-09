import data from "./data";
import call from "./fn";
import * as namespace from "./fn";
import snapshot, { live } from "./mutable";
import forwarded, { beforeDefault } from "./cycle-a";
import { marker } from "./unused";

const fs = require("fs");

it("reuses stable local bindings after concatenation", () => {
	expect(data.calls).toEqual(["left", "right"]);
	expect(call()).toBeUndefined();
	expect(Reflect.apply(namespace.default, namespace, [])).toBe(namespace);
});

it("preserves snapshot and initialization semantics", () => {
	expect(snapshot()).toBe("original");
	expect(live()).toBe("updated");
	expect(forwarded.value).toBe("initialized");
	expect(beforeDefault).toBe("ReferenceError");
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
	expect(aliases.get("./fn.js")).toBe(false);
	expect(aliases.get("./mutable.js")).toBe(true);
	expect(aliases.get("./cycle-a.js")).toBe(true);
	expect(aliases.get("./unused.js")).toBe(false);
});
