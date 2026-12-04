import type Value from '@example/build-value';
export type { Named } from '@example/build-named';
export type * from '@example/build-star';

// Stripping the inline modifier can leave a runtime import for side effects.
import { type Inline } from '@example/runtime';
