import {
	plainFunction,
	arrowFunction,
	usesThis,
	nestedFunctionThis,
	nestedArrowThis,
	localFunction,
	localVar,
	localThis,
	reassignedLocal,
	moduleExportsFunction,
	typeScriptHeader,
	assignedTwice,
	destructured,
	definedAgain,
	writtenByMethod
} from "./functions";
import { escapedFunction } from "./escaped";
import { evalNeighbor, runEval } from "./eval-module";
import { annexB } from "./annex-b";
import { reexportedPlain, reexportedThis } from "./reexport";
import { useState, jsx, Component } from "./react-like";

it("should keep the same results for this-free CommonJS exports", () => {
	expect(plainFunction()).toBe("plain");
	expect(arrowFunction()).toBe("arrow");
	expect(nestedFunctionThis()()).toBeUndefined();
	expect(localFunction()).toBe("local");
	expect(localVar()).toBe("local var");
	expect(moduleExportsFunction()).toBe("module.exports");
	expect(typeScriptHeader()).toBe("typescript");
	expect(reexportedPlain()).toBe("plain");
	expect(useState(1)[0]).toBe(1);
	expect(jsx("div", {}).type).toBe("div");
	expect(new Component({ a: 1 }).props.a).toBe(1);
});

it("should call CommonJS exports that read this without a receiver", () => {
	expect(usesThis()).toBeUndefined();
	expect(nestedArrowThis()()).toBeUndefined();
	expect(localThis()).toBeUndefined();
	expect(reassignedLocal()).toBeUndefined();
	expect(assignedTwice()).toBeUndefined();
	expect(destructured()).toBeUndefined();
	expect(definedAgain()).toBeUndefined();
	expect(reexportedThis()).toBeUndefined();
});

it("should keep the call wrapper for exports written by a method", () => {
	expect(writtenByMethod()).toBe("first");
	// `install` receives the exports object as `this` and replaces an export.
	require("./functions").install();
	expect(writtenByMethod()).toBeUndefined();
});

it("should keep the call wrapper for modules with unknown exports", () => {
	expect(escapedFunction()).toBe("escaped");
	expect(evalNeighbor()).toBe("neighbor");
	expect(runEval()).toBe(2);
});

it("should keep the call wrapper for Annex B function redeclarations", () => {
	const annexBExports = require("./annex-b");
	expect(annexB()).not.toBe(annexBExports);
});
