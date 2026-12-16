import {
	afterReturn,
	afterThrow,
	constantConditional,
	constantIf,
	constantLogical,
	constantNullish,
	constantTypeof,
	inLoop,
	inSwitch,
	nestedLogical
} from "./removed";
import {
	constantLive,
	guarded,
	hoisted,
	nullishLive,
	sharedAfterReturn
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
});

it("should keep functions reachable from live code", () => {
	expect(guarded(true)).toBe("early");
	expect(guarded(false)).toBe("late");
	expect(constantLive()).toBe("chosen");
	expect(nullishLive()).toBe("fallback");
	expect(hoisted()).toBe("hoisted");
	expect(sharedAfterReturn()).toBe("shared");
});
