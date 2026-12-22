import { asyncReceiver, asyncLive, bump } from "./async-lib";

export const read = () => {
	bump();
	return [
		asyncReceiver(),
		asyncReceiver(),
		asyncReceiver(),
		asyncReceiver(),
		asyncLive
	];
};
