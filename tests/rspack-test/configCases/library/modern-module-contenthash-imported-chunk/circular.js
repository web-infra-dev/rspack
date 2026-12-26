import { value } from "value";
import { name } from "./importer";

export function circular() {
	return [name(), value()];
}
