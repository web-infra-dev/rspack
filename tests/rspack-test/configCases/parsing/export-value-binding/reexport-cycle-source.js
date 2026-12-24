import { read } from "./reexport-cycle-reader";

export const value = "initialized";
export const result = read();
