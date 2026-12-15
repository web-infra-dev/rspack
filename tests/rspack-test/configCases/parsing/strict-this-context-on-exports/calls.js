import declaredDefault, { declaredCall, declaredTag } from "./exporter-loose";
import { strictCall, strictThis } from "./exporter-strict";
import { autoCall, autoThis } from "./exporter-auto";
import { viaBarrel, viaStrict, viaStar } from "./barrel-auto";
import { fromAutoThis } from "./barrel-loose";
import importedDefault from "./default-of-import";
import { cjsCall, cjsThis, definedCall } from "./cjs-loose";
import { cjsAuto } from "./cjs-auto";
import { cjsCall as cjsViaRequire } from "./cjs-require";

it("should bind this to the exports object only where the wrapper is dropped", () => {
	expect(declaredCall()).toBe("object");
	expect(declaredTag`declared tag`).toBe("object");
	expect(declaredDefault()).toBe("object");
	expect(strictCall()).toBe("strict");
	expect(strictThis()).toBe("undefined");
	expect(autoCall()).toBe("auto");
	expect(autoThis()).toBe("undefined");
	expect(viaBarrel()).toBe("object");
	expect(viaStrict()).toBe("undefined");
	expect(viaStar()).toBe("object");
	expect(fromAutoThis()).toBe("undefined");
	expect(importedDefault()).toBe("undefined");
	expect(cjsCall()).toBe("cjs");
	expect(definedCall()).toBe("defined");
	expect(cjsAuto()).toBe("cjs auto");
	expect(cjsViaRequire()).toBe("cjs");
});

it("should preserve this when assigning a property on a re-exported function", () => {
	expect(cjsThis.version).toBe(1);
	expect(cjsThis()).toBeUndefined();
});
