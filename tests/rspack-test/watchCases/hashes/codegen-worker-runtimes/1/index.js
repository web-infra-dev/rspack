import './stable';
import { main } from './shared';
console.log(main);
new Worker(new URL('./worker.js', import.meta.url));
