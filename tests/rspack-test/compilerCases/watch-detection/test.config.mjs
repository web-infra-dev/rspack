import path from "node:path";
import fs from "node:fs";
import { createFsFromVolume, Volume } from "memfs";

function createTestCase(changeTimeout, invalidate) {
  const memfs = createFsFromVolume(new Volume());

  return {
    description: `time between changes ${changeTimeout}ms${invalidate ? " with invalidate call" : ""}`,
    options(context) {
      const input = context.getDist("input");
      fs.cpSync(context.getSource("src"), input, { recursive: true });
      return {
        mode: "development",
        context: input,
        entry: context.getSource("delay-loader.mjs") + "!./file.js",
        output: {
          path: "/directory",
          filename: "bundle.js"
        }
      };
    },
    async compiler(context, compiler) {
      compiler.outputFileSystem = memfs;
    },
    async build(context, compiler) {
      const filePath = path.join(compiler.context, "file.js");
      const file2Path = path.join(compiler.context, "file2.js");
      return new Promise((resolve, reject) => {
        try {
          let onChange;
          compiler.hooks.done.tap("WatchDetectionTest", () => {
            try {
              if (onChange) onChange();
            } catch (e) {
              console.error(e);
            }
          });
          let watcher;

          step1();

          function step1() {
            onChange = () => {
              if (
                memfs.readFileSync("/directory/bundle.js") &&
                memfs
                  .readFileSync("/directory/bundle.js")
                  .toString()
                  .indexOf("original") >= 0
              )
                step2();
            };

            watcher = compiler.watch(
              {
                aggregateTimeout: 50
              },
              () => { }
            );
          }

          function step2() {
            onChange = () => {
              expect(compiler.modifiedFiles).not.toBe(undefined);
              expect(compiler.removedFiles).not.toBe(undefined);
            };

            writeFileStep(filePath, "require('./file2'); again");

            setTimeout(step3, changeTimeout);
          }

          function step3() {
            if (invalidate) watcher.invalidate();
            writeFileStep(file2Path, "wrong");

            setTimeout(step4, changeTimeout);
          }

          function step4() {
            onChange = () => {
              expect(compiler.modifiedFiles).not.toBe(undefined);
              expect(compiler.removedFiles).not.toBe(undefined);
              if (
                memfs
                  .readFileSync("/directory/bundle.js")
                  .toString()
                  .indexOf("correct") >= 0
              )
                step5();
            };

            writeFileStep(file2Path, "correct");
          }

          function step5() {
            onChange = null;

            watcher.close(() => {
              setTimeout(resolve, 100);
            });
          }

          function writeFileStep(file, content) {
            try {
              fs.writeFileSync(file, content, "utf-8");
            } catch (err) {
              reject(err);
            }
          }
        } catch (e) {
          console.error(e);
          reject(e);
        }
      });
    }
  };
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
  createTestCase(500, true),
  createTestCase(500, false),
  createTestCase(10, true),
  createTestCase(10, false)
];
