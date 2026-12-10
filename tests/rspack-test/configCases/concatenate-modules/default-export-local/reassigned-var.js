var local = "initial";
export default local;
for (local of ["updated"]) {}
export { local as live };
