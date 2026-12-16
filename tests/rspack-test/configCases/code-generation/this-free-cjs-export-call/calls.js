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
	assignedTwiceThisFree,
	definedAgain
} from "./functions";
import { escapedFunction } from "./escaped";
import { evalNeighbor, runEval } from "./eval-module";
import { annexB } from "./annex-b";
import { reexportedPlain, reexportedThis } from "./reexport";
import { useState, jsx, Component } from "./react-like";
import { sameFileOverwrite } from "./same-file-overwrite";
import { moduleExportsOverwrite } from "./module-exports-overwrite";
import { objectAssignOverwrite } from "./object-assign-overwrite";
import { localThenForward } from "./local-then-forward";
import { replacedByForward } from "./replaced-by-forward";
import { namedReexport } from "./named-reexport";
import { destructured, destructuredNeighbor } from "./destructured";
import { writtenByMethod, untouchedByMethod } from "./written-by-method";
import { writtenInternally } from "./written-internally";
import { viaGetter, trigger } from "./getter-write";
import { requiredElsewhere } from "./required-elsewhere";
import { namespaceImported } from "./namespace-imported";
import * as namespaceImportedModule from "./namespace-imported";
import { forwardedThroughThis } from "./forwarded-through-this";
import { namedForwardWritten } from "./named-forward-written";
import { reexportedOverwrite } from "./reexport-overwrite";
import { subForwardOverwrite } from "./sub-forward-overwrite";
import { conditionalSubForward } from "./conditional-sub-forward";
import { conditionalForward } from "./conditional-forward";
import { toString as conditionalForwardInherited } from "./conditional-forward-inherited";
import { nestedNsOverwrite } from "./nested-ns-overwrite";
import { nestedNsProp } from "./nested-ns-prop-overwrite";
import { viaDescriptorAccessor, triggerAccessor } from "./descriptor-accessor";
import { viaDescriptorProto, triggerProto } from "./descriptor-proto";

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
	expect(definedAgain()).toBeUndefined();
	expect(reexportedThis()).toBeUndefined();
});

it("should keep the call wrapper for exports the module's own code writes", () => {
	expect(writtenInternally()).toBeUndefined();
	expect(trigger).toBe(true);
	expect(viaGetter()).toBeUndefined();
});

it("should keep the call wrapper for a forward that the forwarder writes after", () => {
	expect(forwardedThroughThis()).toBe("target");
});

it("should not track writes made by a method that another module calls on the exports object", () => {
	expect(writtenByMethod()).toBe("first");
	const writtenByMethodExports = require("./written-by-method");
	writtenByMethodExports.install();
	expect(writtenByMethod()).toBe(writtenByMethodExports);
	expect(untouchedByMethod()).toBe("untouched");
	expect(namedForwardWritten()).toBe("target");
	const namedForwardExports = require("./named-forward-written");
	namedForwardExports.install();
	expect(namedForwardWritten()).toBe(namedForwardExports);
});

it("should keep the call wrapper for an ESM re-export of an overwritten CommonJS export", () => {
	expect(reexportedOverwrite()).toBeUndefined();
});

it("should keep the call wrapper for destructured exports", () => {
	expect(destructured()).toBeUndefined();
	expect(destructuredNeighbor()).toBe("neighbor");
});

it("should drop the call wrapper even when the module is also required or namespace-imported elsewhere", () => {
	expect(require("./required-elsewhere").requiredElsewhere).toBe(requiredElsewhere);
	expect(requiredElsewhere()).toBe("required elsewhere");
	expect(namespaceImportedModule.namespaceImported).toBe(namespaceImported);
	expect(namespaceImported()).toBe("namespace imported");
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

it("should keep the call wrapper for re-exported names that the module overwrites", () => {
	expect(sameFileOverwrite()).toBeUndefined();
	expect(moduleExportsOverwrite()).toBeUndefined();
	expect(objectAssignOverwrite()).toBeUndefined();
	expect(localThenForward()).toBeUndefined();
	expect(replacedByForward()).toBeUndefined();
});

it("should keep the call wrapper for names assigned more than once", () => {
	expect(assignedTwiceThisFree()).toBe("second");
});

it("should follow a CommonJS re-export that is the only write to its name", () => {
	expect(namedReexport()).toBe("named");
});

it("should keep the call wrapper for sub-property whole-object forwards and nested namespace overwrites", () => {
	expect(subForwardOverwrite()).toBeUndefined();
	expect(conditionalSubForward()).toBeUndefined();
	expect(conditionalForward()).toBeUndefined();
	expect(conditionalForwardInherited()).toBe("[object Undefined]");
	expect(nestedNsOverwrite()).toBeUndefined();
	expect(nestedNsProp()).toBeUndefined();
});

it("should keep the call wrapper when a property descriptor uses accessors or __proto__", () => {
	expect(triggerAccessor).toBe(true);
	expect(viaDescriptorAccessor()).toBeUndefined();
	expect(triggerProto).toBe(true);
	expect(viaDescriptorProto()).toBeUndefined();
});
