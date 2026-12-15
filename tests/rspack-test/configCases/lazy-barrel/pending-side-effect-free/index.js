import { hookFoo } from "./build-hook-barrel.js";
import { getIssuerFoo } from "./a.js";
import { getIssuerBar } from "./b.js";

it("should keep pending forwarded names when factoryMeta.sideEffectFree is set during build", () => {
	expect(hookFoo).toBe("hookFoo");
});

it("should keep pending forwarded names when an issuer-scoped sideEffects rule only matches one importer", () => {
	expect(getIssuerFoo()).toBe("issuerFoo");
	expect(getIssuerBar()).toBe("issuerBar");
});
