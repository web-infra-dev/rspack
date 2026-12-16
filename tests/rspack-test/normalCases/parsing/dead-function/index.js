import {
	afterBreak,
	afterContinue,
	afterIfElse,
	afterMixedBranches,
	afterReturn,
	afterThrow,
	afterTry,
	arrowBehindDeadCode,
	constantConditional,
	constantIf,
	constantLogical,
	constantNullish,
	constantTypeof,
	cycleBehindDeadCode,
	inLoop,
	inSwitch,
	nestedLogical
} from "./removed";
import {
	callsRecursive,
	constantLive,
	doWhileContinue,
	exportedLater,
	guarded,
	hoisted,
	nullishLive,
	oneBranchReturns,
	sharedAfterReturn,
	table
} from "./kept";

it("should drop local functions only reachable from constant dead code", () => {
	expect(constantIf()).toBe("if");
	expect(constantLogical()).toBe(0);
	expect(constantConditional()).toBe("conditional");
	expect(constantNullish()).toBe(1);
	expect(constantTypeof()).toBe("typeof");
	expect(afterReturn()).toBe("return");
	expect(afterThrow()).toBe("fail");
	expect(inSwitch(1)).toBe("one");
	expect(inSwitch(2)).toBe("other");
	expect(nestedLogical()).toBe("nested");
	expect(inLoop(["first"])).toBe("first");
	expect(inLoop([])).toBe("empty");
	expect(cycleBehindDeadCode()).toBe("cycle");
	expect(arrowBehindDeadCode()).toBe(0);
});

it("should drop code after every terminating branch", () => {
	expect(afterBreak([2, 3])).toBe(2);
	expect(afterContinue([2, 3])).toBe(5);
	expect(afterIfElse(true)).toBe("yes");
	expect(afterIfElse(false)).toBe("no");
	expect(afterTry(() => "called")).toBe("called");
	expect(afterTry(() => {
		throw new Error("fail");
	})).toBe("caught");
	expect(afterMixedBranches([1, 0, 2, 1])).toBe("1,0");
});

it("should keep functions reachable from live code", () => {
	expect(guarded(true)).toBe("early");
	expect(guarded(false)).toBe("late");
	expect(constantLive()).toBe("chosen");
	expect(nullishLive()).toBe("fallback");
	expect(hoisted()).toBe("hoisted");
	expect(sharedAfterReturn()).toBe("shared");
	expect(exportedLater()).toBe("exported-later");
	expect(table.inTable()).toBe("table");
	expect(callsRecursive()).toBe("recursive");
	expect(doWhileContinue()).toBe(3);
	expect(oneBranchReturns(false)).toBe("late");
	expect(oneBranchReturns(true)).toBe("early");
});
