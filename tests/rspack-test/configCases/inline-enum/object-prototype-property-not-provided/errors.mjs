const errors = [
  /export 'Color'\.'Purple' \(imported as 'Color'\) was not found in '\.\/barrel' \(possible exports: Blue, Red\)/,
  /export 'json'\.'hasOwnProperty' \(imported as 'json'\) was not found in '\.\/barrel'/,
  /export 'ns'\.'hasOwnProperty' \(imported as 'ns'\) was not found in '\.\/barrel'/,
];

// One set per config.
export default [...errors, ...errors];
