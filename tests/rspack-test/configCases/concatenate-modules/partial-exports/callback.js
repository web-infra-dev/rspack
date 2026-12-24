import { offset } from "./offset";

export function seed() {
	return 40;
}
export const answer = globalThis.readSeed() + offset;
