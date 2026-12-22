await Promise.resolve();
export function asyncReceiver() {
	return this;
}
export let asyncLive = 0;
export const bump = () => {
	asyncLive++;
};
