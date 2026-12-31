import { readFileSync } from "fs";
import { join } from "path";
import * as card from "./card.css";
import * as keyframes from "./keyframes.css";
import * as reexport from "./reexport.css";

it("should CSS-escape @value imported local identifiers without escaping plain @value literals", () => {
	expect(keyframes.fade).toBe("keyframes.css__fade");
	expect(keyframes["slide.in"]).toBe("keyframes.css__slide.in");
	expect(reexport.fade).toBe("keyframes.css__fade");
	expect(card.fade).toBe("keyframes.css__fade");
	expect(card.myFade).toBe("keyframes.css__fade");
	expect(card.chainedFade).toBe("keyframes.css__fade");
	expect(card.slideIn).toBe("keyframes.css__slide.in");
	expect(card.composedAnim).toBe(
		"keyframes.css__fade 1.5s ease-in-out infinite"
	);
	expect(card.local).toBe("card.css__local");
	expect(card.imported).toBe("card.css__imported");
	expect(card.primary).toBe("#ff0000");
	expect(card.spacing).toBe("1.5rem");
	expect(card.borderStyle).toBe("1px solid #ccc");
	expect(card.fontStack).toBe('"Open Sans", sans-serif');
	expect(card.rgbColor).toBe("rgb(1, 2, 3)");

	const css = readFileSync(join(__dirname, `bundle${__STATS_I__}.css`), "utf-8");

	expect(css).toContain("@keyframes keyframes\\.css__fade");
	expect(css).toContain("@keyframes keyframes\\.css__slide\\.in");

	expect(css).toContain("animation: card\\.css__pulse 1s infinite;");
	expect(css).toContain("animation: keyframes\\.css__fade 1s infinite;");
	expect(css).toContain("animation-name: keyframes\\.css__fade;");
	expect(css).toContain("animation: keyframes\\.css__fade 2s linear;");
	expect(css).toContain("animation: keyframes\\.css__fade 3s ease;");
	expect(css).toContain("animation: keyframes\\.css__fade 4s ease-out;");
	expect(css).toContain("animation-name: keyframes\\.css__slide\\.in;");
	expect(css).toContain(
		"animation: keyframes\\.css__fade 1.5s ease-in-out infinite;"
	);

	expect(css).not.toContain("keyframes.css__fade");
	expect(css).not.toContain("keyframes.css__slide.in");

	expect(css).toContain("color: #ff0000;");
	expect(css).toContain("margin: 1.5rem;");
	expect(css).toContain("border: 1px solid #ccc;");
	expect(css).toContain('font-family: "Open Sans", sans-serif;');
	expect(css).toContain("background: rgb(1, 2, 3);");
});
