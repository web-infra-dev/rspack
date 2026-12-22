import { wrap } from "./helper";
import { value } from "./target";

export const read = () => wrap([value(), value(), value(), value()]);
