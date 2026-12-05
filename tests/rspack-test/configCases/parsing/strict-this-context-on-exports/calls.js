import declaredDefault, { declaredCall, declaredTag } from "./exporter-loose";
import { strictCall, strictTag } from "./exporter-strict";
import { autoCall, autoThis } from "./exporter-auto";
import { viaBarrel, viaStrict, viaStar } from "./barrel-auto";
import { fromAutoThis } from "./barrel-loose";
import importedDefault from "./default-of-import";
import { cjsCall, definedCall } from "./cjs-loose";
import { cjsAuto } from "./cjs-auto";
import { cjsCall as cjsViaRequire } from "./cjs-require";

it("should bind this to the exports object only where the wrapper is dropped", () => {
	expect(declaredCall()).toBe("object");
	expect(declaredTag`declared tag`).toBe("object");
	expect(declaredDefault()).toBe("object");
	expect(strictCall()).toBe("strict");
	expect(strictTag`strict tag`).toBe("strict tag");
	expect(autoCall()).toBe("auto");
	expect(autoThis()).toBe("undefined");
	expect(viaBarrel()).toBe("object");
	expect(viaStrict()).toBe("strict");
	expect(viaStar()).toBe("object");
	expect(fromAutoThis()).toBe("undefined");
	expect(importedDefault()).toBe("undefined");
	expect(cjsCall()).toBe("cjs");
	expect(definedCall()).toBe("defined");
	expect(cjsAuto()).toBe("cjs auto");
	expect(cjsViaRequire()).toBe("cjs");
});
