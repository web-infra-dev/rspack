import { readVarDefault } from "./cycle-b";

export let beforeVarDefault;
try {
	beforeVarDefault = readVarDefault();
} catch (error) {
	beforeVarDefault = error.name;
}
var local = "initialized";
export default local;
