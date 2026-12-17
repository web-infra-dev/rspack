import { value } from 'external';
import { readFileSync } from 'shared';
export * from 'external';

globalThis.result = [value, readFileSync];
globalThis.done = Promise.all([import('external'), import('shared'), import('lazy')]);
