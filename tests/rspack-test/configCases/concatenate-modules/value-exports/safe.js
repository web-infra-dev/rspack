import { start } from "./start";

export const before = 0;
export let counter = 0;
export const increment = () => ++counter;
export const read = () => start + counter;
