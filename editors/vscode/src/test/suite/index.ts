// Runs every compiled *.test.js in this folder with mocha, inside the VS Code host.

import * as fs from "fs";
import * as path from "path";
import Mocha = require("mocha");

export function run(): Promise<void> {
  const mocha = new Mocha({ ui: "tdd", color: true, timeout: 20_000 });
  for (const file of fs.readdirSync(__dirname)) {
    if (file.endsWith(".test.js")) {
      mocha.addFile(path.join(__dirname, file));
    }
  }
  return new Promise<void>((resolve, reject) => {
    mocha.run((failures) => {
      if (failures > 0) {
        reject(new Error(`${failures} test(s) failed.`));
      } else {
        resolve();
      }
    });
  });
}
