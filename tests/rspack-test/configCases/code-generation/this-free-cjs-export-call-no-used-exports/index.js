import { plain } from "./lib";
import { esmPlain } from "./esm";

const source = require("fs").readFileSync(__filename, "utf-8");
const access = (module, name) => `[\\w$]*${module}[\\w$]*\\.${name}`;
const bareCall = (module, name) =>
	new RegExp(`(?<![\\w$,])${access(module, name)}\\(`);
const wrappedCall = (module, name) =>
	new RegExp(`\\(0,\\s*${access(module, name)}\\)\\(`);

it("should drop the call wrapper for this-free CommonJS exports even without usedExports", () => {
	expect(plain()).toBe("plain");
	expect(source).toMatch(bareCall("lib", "plain"));
	expect(source).not.toMatch(wrappedCall("lib", "plain"));
});

it("should still drop the call wrapper for this-free ESM exports", () => {
	expect(esmPlain()).toBe("esm");
	expect(source).toMatch(bareCall("esm", "esmPlain"));
	expect(source).not.toMatch(wrappedCall("esm", "esmPlain"));
});
