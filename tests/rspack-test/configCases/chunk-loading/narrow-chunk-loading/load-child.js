export const loadChild = () => import("./child").then(m => m.value);
