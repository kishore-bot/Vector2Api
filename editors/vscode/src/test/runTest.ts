// Starts VS Code with the extension and runs the suites in ./suite inside it.
// `npm run test:vscode`. Needs a download of VS Code the first time.

import * as path from "path";
import { runTests } from "@vscode/test-electron";

async function main(): Promise<void> {
  const extensionDevelopmentPath = path.resolve(__dirname, "../../");
  const extensionTestsPath = path.resolve(__dirname, "./suite/index");
  await runTests({ extensionDevelopmentPath, extensionTestsPath });
}

main().catch((error: unknown) => {
  console.error("Failed to run the VS Code tests:", error);
  process.exit(1);
});
