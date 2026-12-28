const [name, value] = __resourceQuery.slice(1).split("=");

Object(exports)[name] = Number(value);
Object(exports).local = "from dynamic source";

if (name === "a") {
	Object.defineProperty(exports, "__proto__", {
		enumerable: true,
		get: () => exports.a
	});
	Object(exports).setA = next => {
		Object(exports).a = next;
	};
	Object(exports).default = "excluded default";
}

if (name === "b") {
	Object(exports).a = 999;
}
