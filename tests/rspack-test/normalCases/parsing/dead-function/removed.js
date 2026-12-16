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

function lazyStart() {
	return lazyPing();
}

function lazyPing() {
	return lazyPong();
}

function lazyPong() {
	lazyPing();
	return import("./missing-cycle");
}

export function cycleBehindDeadCode() {
	if (false) lazyStart();
	return "cycle";
}

const lazyArrow = () => import("./missing-arrow");

export function arrowBehindDeadCode() {
	return 0 && lazyArrow();
}

function lazyBreak() {
	return import("./missing-break");
}

export function afterBreak(items) {
	let count = 0;
	for (const item of items) {
		count += item;
		break;
		lazyBreak();
		import("./missing-break-statement");
	}
	return count;
}

function lazyContinue() {
	return import("./missing-continue");
}

export function afterContinue(items) {
	let count = 0;
	for (const item of items) {
		count += item;
		continue;
		lazyContinue();
	}
	return count;
}

function lazyIfElse() {
	return import("./missing-if-else");
}

export function afterIfElse(flag) {
	if (flag) {
		return "yes";
	} else {
		return "no";
	}
	lazyIfElse();
}

function lazyTry() {
	return import("./missing-try");
}

export function afterTry(callback) {
	try {
		return callback();
	} catch {
		return "caught";
	}
	lazyTry();
}

function lazyMixed() {
	return import("./missing-mixed");
}

export function afterMixedBranches(items) {
	const seen = [];
	for (const item of items) {
		if (item > 1) {
			break;
		} else {
			seen.push(item);
			continue;
		}
		lazyMixed();
	}
	return seen.join(",");
}
