import { change, read } from "./wrapper.cjs";
export { value } from "./wrapper.cjs";
change();
export const provided = () => read();
