let count = 0;

export function inc() {
  count++;
  return count;
}

export default function getDefaultCount() {
  return count;
}
