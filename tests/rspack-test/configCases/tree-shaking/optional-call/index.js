import * as barrel from "./barrel";
import { inner } from "./barrel";
import * as missing from "./missing";
import * as namespace from "./namespace";

it("should only reference the export of an optional namespace call", () => {
	expect(namespace.getUsed?.()).toBe(false);
	expect(barrel.inner.getUsed?.()).toBe(false);
});

it("should keep an optional call of a missing export", () => {
	expect(missing.notHere?.()).toBe(undefined);
	expect(missing.notHere?.().value).toBe(undefined);
	expect(barrel.inner.notHere?.()).toBe(undefined);
	expect(inner.notHere?.()).toBe(undefined);
	expect(missing.getUsed?.()).toBe(false);
});

it("should keep the receiver of an optional call", () => {
	expect(barrel.inner.obj.getThis?.()).toBe(barrel.inner.obj);
	expect(barrel.inner.obj.notHere?.()).toBe(undefined);
});

it("should only reference the export of an optional require call", () => {
	const required = require("./required");
	expect(required.getUsed?.()).toBe(false);
	expect(required.notHere?.()).toBe(undefined);
});

it("should only reference the export of an optional dynamic import call", async () => {
	const imported = await import(/* webpackMode: "eager" */ "./imported");
	expect(imported.getUsed?.()).toBe(false);
	expect(imported.notHere?.()).toBe(undefined);
});

it("should only reference the export of an optional call in an import().then() callback", () =>
	import(/* webpackMode: "eager" */ "./imported-then").then((imported) => {
		expect(imported.getUsed?.()).toBe(false);
		expect(imported.notHere?.()).toBe(undefined);
	}));
