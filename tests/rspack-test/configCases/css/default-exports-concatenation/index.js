import styles from "./style.module.css";
import partial from "./partial.module.css";
import emptyStyles from "./empty.module.css";

it("should concatenate default-export CSS modules", () => {
	expect({
		styles,
		button: styles.button,
		btnPrimary: styles["btn-primary"],
		proto: styles.__proto__,
		hasOwnProto: Object.prototype.hasOwnProperty.call(styles, "__proto__"),
		missing: styles.missing,
		partialUsed: partial.used,
		partialMissing: partial.missing,
		emptyStyles,
	}).toMatchFileSnapshotSync(`${__SNAPSHOT__}/exports.txt`);
});
