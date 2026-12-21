import {
	plainFunction, arrowFunction, usesThis, nestedFunctionThis, nestedArrowThis,
	localFunction, localVar, localThis, reassignedLocal, moduleExportsFunction,
	typeScriptHeader, assignedTwice, assignedTwiceThisFree, definedAgain,
	writtenByMethod, untouchedByMethod
} from "./functions";
import * as functions from "./functions";
import {
	namedReexport, sameFileOverwrite, localThenForward, namedForwardWritten,
	nestedNsOverwrite, nestedNsProp
} from "./named-forwards";
import { reexportedPlain, reexportedThis, reexportedOverwrite } from "./reexport";
import { useState, jsx, Component } from "./react-like";
import { escapedFunction } from "./escaped";
import { evalNeighbor, runEval } from "./eval-module";
import { annexB } from "./annex-b";
import { destructured, destructuredNeighbor } from "./destructured";
import { writtenInternally } from "./written-internally";
import { viaGetter, trigger } from "./getter-write";
import { viaDescriptorAccessor, triggerAccessor } from "./descriptor-accessor";
import { viaDescriptorProto, triggerProto } from "./descriptor-proto";
import { moduleExportsOverwrite } from "./module-exports-overwrite";
import { objectAssignOverwrite } from "./object-assign-overwrite";
import { replacedByForward } from "./replaced-by-forward";
import { forwardedThroughThis } from "./forwarded-through-this";
import { forwardedThroughThis as esmPlain } from "./forwarded-through-this-target";
import { subForwardOverwrite } from "./sub-forward-overwrite";
import { conditionalSubForward } from "./conditional-sub-forward";
import { conditionalForward } from "./conditional-forward";
import { toString as conditionalForwardInherited } from "./conditional-forward-inherited";

const access = String.raw`[\w$]+(?:\.[\w$]+|\["[\w$]+"\])`;
const bare = new RegExp(`=>\\s*${access}\\(`);
const wrapped = new RegExp(`=>\\s*\\(0,\\s*${access}\\)\\(`);

it("should drop the call wrapper only for this-free exports", () => {
	expect(require("./functions").plainFunction).toBe(plainFunction);
	expect(functions.arrowFunction).toBe(arrowFunction);
	expect(new Component({ a: 1 }).props.a).toBe(1);
	expect(trigger).toBe(true);
	expect(triggerAccessor).toBe(true);
	expect(triggerProto).toBe(true);

	for (const [form, call, expected, receiver] of [
		[bare, () => plainFunction(), "plain"],
		[bare, () => arrowFunction(), "arrow"],
		[bare, () => nestedFunctionThis()()],
		[bare, () => localFunction(), "local"],
		[bare, () => localVar(), "local var"],
		[bare, () => moduleExportsFunction(), "module.exports"],
		[bare, () => typeScriptHeader(), "typescript"],
		[bare, () => esmPlain(), "target"],
		[bare, () => reexportedPlain(), "plain"],
		[bare, () => namedReexport(), "named"],
		[bare, () => useState(1)[0], 1],
		[bare, () => jsx("div", {}).type, "div"],
		[bare, () => writtenByMethod(), "first", require("./functions")],
		[bare, () => untouchedByMethod(), "untouched"],
		[bare, () => namedForwardWritten(), "target", require("./named-forwards")],

		[wrapped, () => usesThis()],
		[wrapped, () => nestedArrowThis()()],
		[wrapped, () => localThis()],
		[wrapped, () => reassignedLocal()],
		[wrapped, () => assignedTwice()],
		[wrapped, () => assignedTwiceThisFree(), "second"],
		[wrapped, () => definedAgain()],
		[wrapped, () => reexportedThis()],
		[wrapped, () => writtenInternally()],
		[wrapped, () => viaGetter()],
		[wrapped, () => viaDescriptorAccessor()],
		[wrapped, () => viaDescriptorProto()],
		[wrapped, () => destructured()],
		[wrapped, () => destructuredNeighbor(), "neighbor"],
		[wrapped, () => escapedFunction(), "escaped"],
		[wrapped, () => evalNeighbor(), "neighbor"],
		[wrapped, () => runEval(), 2],
		[wrapped, () => annexB() !== require("./annex-b"), true],

		[wrapped, () => sameFileOverwrite()],
		[wrapped, () => reexportedOverwrite()],
		[wrapped, () => moduleExportsOverwrite()],
		[wrapped, () => objectAssignOverwrite()],
		[wrapped, () => localThenForward()],
		[wrapped, () => replacedByForward()],
		[wrapped, () => forwardedThroughThis(), "target"],
		[wrapped, () => subForwardOverwrite()],
		[wrapped, () => conditionalSubForward()],
		[wrapped, () => conditionalForward()],
		[wrapped, () => conditionalForwardInherited(), "[object Undefined]"],
		[wrapped, () => nestedNsOverwrite()],
		[wrapped, () => nestedNsProp()]
	]) {
		const code = call.toString();
		expect(code).toMatch(form);
		expect(call(), code).toBe(expected);
		if (receiver) {
			receiver.install();
			expect(call(), code).toBe(receiver);
		}
	}
});
