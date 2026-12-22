globalThis.captureConstantImportsBarrel = true;

export {
	fn as renamedFn,
	live as renamedLive,
	receiver as reexportedReceiver
} from "./lib";
export * from "./star";
import * as nested from "./star";
export { nested };
