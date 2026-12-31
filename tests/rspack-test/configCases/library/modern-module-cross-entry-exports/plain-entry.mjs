const internalPlain = () => 'plain';

export { internalPlain as orig };
export default function plainDefault() {
  return 'plain-default';
}
