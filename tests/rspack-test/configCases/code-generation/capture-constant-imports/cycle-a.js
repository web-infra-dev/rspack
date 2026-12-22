import { cycleB } from "./cycle-b";

export const cycleA = () => "a";
export const callCycleB = () => cycleB();
export function usesCycleB() {
	return [cycleB(), this];
}
