import { readDefault } from "./cycle-b";

const local = { value: "initialized" };
let beforeDefault;
try {
	beforeDefault = readDefault();
} catch (error) {
	beforeDefault = error.name;
}

export { beforeDefault };
export default local;
