function lazyTop() {
	return import("./missing-top");
}

if (false) lazyTop();

function lazyFalse() {
	return import("./missing-false");
}

export function constantIf() {
	if (false) lazyFalse();
	return "if";
}

function lazyZero() {
	return import("./missing-zero");
}

export function constantLogical() {
	return 0 && lazyZero();
}

function lazyCompare() {
	return import("./missing-compare");
}

export function constantConditional() {
	return "a" === "b" ? lazyCompare() : "conditional";
}

function lazyNullish() {
	return import("./missing-nullish");
}

export function constantNullish() {
	return 1 ?? lazyNullish();
}

function lazyTypeof() {
	return import("./missing-typeof");
}

export function constantTypeof() {
	if (typeof undefined === "string") lazyTypeof();
	return "typeof";
}

function lazyReturn() {
	return import("./missing-return");
}

export function afterReturn() {
	return "return";
	lazyReturn();
}

function lazyThrow() {
	return import("./missing-throw");
}

function fail() {
	throw new Error("fail");
	lazyThrow();
}

export function afterThrow() {
	try {
		fail();
	} catch (error) {
		return error.message;
	}
}

function lazySwitch() {
	return import("./missing-switch");
}

export function inSwitch(kind) {
	switch (kind) {
		case 1:
			return "one";
			lazySwitch();
		default:
			return "other";
	}
}

function lazyGuard() {
	return import("./missing-guard");
}

function lazyNested() {
	return import("./missing-nested");
}

export function nestedLogical() {
	if (false && lazyGuard()) lazyNested();
	return "nested";
}

function lazyLoop() {
	return import("./missing-loop");
}

export function inLoop(items) {
	for (const item of items) {
		return item;
		lazyLoop();
	}
	return "empty";
}
