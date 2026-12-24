import { offset } from "./offset";
import { initial } from "./back.cjs";

export function seed() {
	return 40;
}
export const value = initial + offset;
