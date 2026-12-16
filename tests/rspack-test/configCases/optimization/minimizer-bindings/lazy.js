import { current } from "./counter";

export function read() {
	return { current, label: "🌍变量" };
}
