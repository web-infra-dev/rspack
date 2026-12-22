import Lib, { few, fn, live, increment, object, receiver } from "./lib";
import * as ns from "./lib";
import * as barrel from "./barrel";
import {
	renamedFn,
	renamedLive,
	star,
	nested,
	reexportedReceiver
} from "./barrel";
import { evalLive, evalUpdate } from "./eval-module";
import { callCycleB, usesCycleB } from "./cycle-a";
import { callCycleA } from "./cycle-barrel";

export const readConstants = () => [
	fn(),
	new Lib().name,
	object.value,
	{ fn }.fn(),
	ns.fn(),
	typeof ns.object
];
export const readReexports = () => [renamedFn(), star(), barrel.star()];
export const readReceivers = () => [
	receiver(),
	ns.receiver(),
	ns.receiver``,
	(0, ns.receiver)(),
	ns.receiver?.(),
	object.receiver(),
	ns.object.receiver(),
	barrel.starReceiver(),
	nested.starReceiver()
];
export const objects = { ns, object, barrel, nested };
export const readLive = () => {
	const before = [live, ns.live, renamedLive, evalLive];
	increment();
	evalUpdate();
	return [before, [live, ns.live, renamedLive, evalLive]];
};
export const readCycles = () => [callCycleB(), callCycleA()];
export const writeImport = () => {
	fn = null;
};
export const writeNamespace = () => {
	ns.object = null;
};
export const repeatReads = () => [
	[object, object, object, object, object],
	[object, object, object, object, object],
	[object, object, object, object, object],
	[Lib, Lib, Lib, Lib, Lib],
	[Lib, Lib, Lib, Lib, Lib],
	[Lib, Lib, Lib, Lib, Lib],
	[Lib, Lib, Lib, Lib, Lib],
	[star, star, star, star, star],
	[star, star, star, star, star],
	[star, star, star, star, star],
	[star, star, star, star, star]
];
export const repeatCalls = () => [
	receiver(),
	receiver(),
	receiver(),
	reexportedReceiver(),
	reexportedReceiver(),
	reexportedReceiver(),
	reexportedReceiver()
];
export const repeatUncapturable = () => [
	[live, live, live, live, live],
	[live, live, live, live, live],
	[live, live, live, live, live],
	[live, live, live, live, live],
	[nested, nested, nested, nested, nested],
	[nested, nested, nested, nested, nested],
	[nested, nested, nested, nested, nested],
	[nested, nested, nested, nested, nested],
	evalUpdate(),
	evalUpdate(),
	evalUpdate(),
	evalUpdate(),
	usesCycleB(),
	usesCycleB(),
	usesCycleB(),
	usesCycleB()
];
export const readFew = () => [few(), few(), few()];
export const readIn = () => ["value" in object, "fn" in ns];
