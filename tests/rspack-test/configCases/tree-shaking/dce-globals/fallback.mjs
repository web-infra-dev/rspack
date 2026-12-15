// The shorthand requires the text rewrite. Expanding PAD moves the free
// reference beyond the original span of the unused function.
export const pad = PAD;
export const options = { DEBUG };

function unused() {
  return provided(import('./missing-after-rewrite.mjs'));
}
