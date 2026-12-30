const { isMainThread: isMain } = await import('node:worker_threads');

export const isMainThread = () => isMain;
export const add = (a, b) => a + b;
export const multiply = async (a, b) => a * b;
