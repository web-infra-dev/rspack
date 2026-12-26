import { circular } from "./circular";

export function importer() {
	return ["importer", circular()];
}

export function name() {
	return ["circular"];
}
