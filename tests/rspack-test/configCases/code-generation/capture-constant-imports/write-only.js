import { star as written, starReceiver } from "./star";

export const write = () => {
	written = null;
};
export const read = () => [
	written(),
	starReceiver(),
	starReceiver(),
	starReceiver(),
	starReceiver()
];
export const readWritten = () => [
	[written, written, written, written, written],
	[written, written, written, written, written],
	[written, written, written, written, written],
	[written, written, written, written, written]
];
