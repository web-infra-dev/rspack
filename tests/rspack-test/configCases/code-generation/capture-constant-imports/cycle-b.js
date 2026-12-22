import { cycleA } from "./cycle-a";

export const cycleB = () => "b";
export const callCycleA = () => cycleA();
