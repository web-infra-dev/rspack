export const spawn = () => new Worker(new URL('./worker.js', import.meta.url));
