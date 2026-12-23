// Starts VS Code with the extension and runs the suites in ./suite inside it.
// `npm run test:vscode`. Needs a download of VS Code the first time.
// Set VECTOR_TEST_PROJECT to a Vector2API project folder to also check the commands against
// its real `vector` CLI (the folder opens as the workspace).

import * as path from "path";
import { runTests } from "@vscode/test-electron";

async function main(): Promise<void> {
  const extensionDevelopmentPath = path.resolve(__dirname, "../../");
  const extensionTestsPath = path.resolve(__dirname, "./suite/index");
  const project = process.env.VECTOR_TEST_PROJECT;
  const launchArgs = ["--disable-workspace-trust", "--skip-welcome", "--skip-release-notes"];
  if (project) {
    launchArgs.unshift(path.resolve(project));
  }
  await runTests({ extensionDevelopmentPath, extensionTestsPath, launchArgs });
}

main().catch((error: unknown) => {
  console.error("Failed to run the VS Code tests:", error);
  process.exit(1);
});
