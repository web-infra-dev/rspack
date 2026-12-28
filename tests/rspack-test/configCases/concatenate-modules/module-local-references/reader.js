import { "special-name" as value, receiver } from "./values";

export function read() {
	return [value, receiver(), value];
}

export function readWithShadow(__rspack_module_ref0__) {
	return [value, __rspack_module_ref0__._];
}
