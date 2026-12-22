import { dependency } from "./dependency";

globalThis.captureConstantImportsTarget = dependency;

const values = [1];
export const value = function () {
	return (this || values)[0];
};
export const readValue = () => value;
