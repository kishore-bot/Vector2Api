// Runs inside VS Code (`npm run test:vscode`), not with plain mocha. It activates the extension and
// drives its commands. With VECTOR_TEST_PROJECT set to a Vector2API project that runTest.ts opens,
// it also checks the commands against the real `vector` CLI of that project.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";
import type { ExtensionApi } from "../../extension";
import type { OperationInfo } from "../../core/types";

const EXTENSION_ID = "vector2api-local.vector2api-vscode";
const project = process.env.VECTOR_TEST_PROJECT;

async function waitFor<T>(what: string, probe: () => T | undefined, ms = 90_000): Promise<T> {
  const until = Date.now() + ms;
  for (;;) {
    const value = probe();
    if (value !== undefined) {
      return value;
    }
    if (Date.now() > until) {
      throw new Error(`Timed out waiting for ${what}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

function studioTab(): vscode.Tab | undefined {
  return vscode.window.tabGroups.all
    .flatMap((group) => group.tabs)
    .find((tab) => tab.label === "Vector Studio" && tab.input instanceof vscode.TabInputWebview);
}

suite("extension in VS Code", () => {
  let api: ExtensionApi;

  suiteSetup(async () => {
    if (process.env.VECTOR_TEST_RUN_AS_NODE === "1") {
      // Test harness on Windows: vector2api.cliPath is VS Code itself, run as Node, which runs
      // forwarder scripts in the project that call the real CLI in WSL. Only children see this.
      process.env.ELECTRON_RUN_AS_NODE = "1";
    }
    if (process.env.VECTOR_TEST_CLI) {
      // Set here, not in the workspace, so the first load at activation does not start it too early.
      await vscode.workspace.getConfiguration("vector2api").update("cliPath", process.env.VECTOR_TEST_CLI, vscode.ConfigurationTarget.Global);
    }
    const extension = vscode.extensions.getExtension<ExtensionApi>(EXTENSION_ID);
    assert.ok(extension, `${EXTENSION_ID} is loaded`);
    api = await extension.activate();
  });

  test("registers every command that package.json lists", async () => {
    const manifest = vscode.extensions.getExtension(EXTENSION_ID)?.packageJSON as {
      contributes: { commands: Array<{ command: string; title: string; category?: string }> };
    };
    const registered = new Set(await vscode.commands.getCommands(true));
    for (const item of manifest.contributes.commands) {
      assert.ok(registered.has(item.command), `${item.command} is registered`);
      // The palette shows "category: title", so a title must not repeat the category.
      assert.ok(!item.title.startsWith(`${item.category}:`), `${item.command} does not repeat its category`);
    }
  });

  test("Vector Studio opens as one webview tab, also when asked twice", async function () {
    this.timeout(30_000);
    await vscode.commands.executeCommand("vector2api.openStudio");
    await vscode.commands.executeCommand("vector2api.openStudio");
    await waitFor("the Studio tab", studioTab, 10_000);
    const count = vscode.window.tabGroups.all.flatMap((group) => group.tabs).filter((tab) => tab.label === "Vector Studio").length;
    assert.strictEqual(count, 1);
    await vscode.window.tabGroups.close(studioTab() as vscode.Tab);
  });

  test("Show live logs opens the Studio, once, and its logs keep the lines of the extension", async function () {
    this.timeout(30_000);
    assert.strictEqual(api.server.state.phase, "stopped");
    api.server.note("info", "a line from the test");
    await vscode.commands.executeCommand("vector2api.showLogs");
    await vscode.commands.executeCommand("vector2api.showLogs");
    await waitFor("the Studio tab", studioTab, 10_000);
    const count = vscode.window.tabGroups.all.flatMap((group) => group.tabs).filter((tab) => tab.label === "Vector Studio").length;
    assert.strictEqual(count, 1);
    assert.ok(api.server.lines.some((line) => line.text === "a line from the test" && line.source === "studio"));
    // The search keybinding has a command that does nothing harmful without a page.
    await vscode.commands.executeCommand("vector2api.studioSearch");
    api.server.clear();
    assert.strictEqual(api.server.lines.length, 0);
    await vscode.window.tabGroups.close(studioTab() as vscode.Tab);
  });

  test("Stop with nothing running does nothing, and the package lists the brand icon and Ctrl+K", async () => {
    await vscode.commands.executeCommand("vector2api.stop");
    assert.strictEqual(api.server.state.phase, "stopped");
    const manifest = vscode.extensions.getExtension(EXTENSION_ID)?.packageJSON as {
      icon: string;
      contributes: { keybindings: Array<{ command: string; key: string; when: string }> };
    };
    assert.strictEqual(manifest.icon, "media/icon.png");
    const root = vscode.extensions.getExtension(EXTENSION_ID)?.extensionPath ?? "";
    for (const file of ["icon.png", "logo.png", "logo-dark.png", "mark.svg", "icon.svg"]) {
      assert.ok(fs.existsSync(path.join(root, "media", file)), `media/${file}`);
    }
    const search = manifest.contributes.keybindings.find((item) => item.command === "vector2api.studioSearch");
    assert.ok(search && search.key === "ctrl+k" && search.when.includes("vector2api.studio"));
  });

  // VECTOR_TEST_FAKE_SERVER is a project folder whose `vector` is VS Code run as Node: `vector run`
  // runs the script `run` in the folder, which serves (prints its address and waits) or crashes,
  // as the file mode.txt says. It checks Run, Stop and Run after a crash with a real child process.
  const fake = process.env.VECTOR_TEST_FAKE_SERVER;
  (fake ? test : test.skip)("Run owns the server: it runs, stops, and runs again after a crash", async function () {
    this.timeout(60_000);
    const folder = fake ?? "";
    const mode = (text: string) => fs.writeFileSync(path.join(folder, "mode.txt"), text);
    await waitFor("the project", () => api.state.projectRoot, 20_000);
    mode("serve");
    assert.strictEqual(await api.server.start(false), undefined);
    await waitFor("running", () => (api.server.state.phase === "running" ? true : undefined), 20_000);
    assert.strictEqual(api.server.state.url, "https://localhost:9555");
    assert.ok(api.server.state.owned && api.server.state.pid !== null);
    assert.ok(api.server.lines.some((line) => line.text.includes("listening on https://localhost:9555")));
    await vscode.commands.executeCommand("vector2api.stop");
    await waitFor("stopped", () => (api.server.state.phase === "stopped" ? true : undefined), 20_000);
    assert.strictEqual(api.server.state.owned, false);

    mode("crash");
    await api.server.start(false);
    await waitFor("failed", () => (api.server.state.phase === "failed" ? true : undefined), 20_000);
    assert.strictEqual(api.server.state.owned, false, "nothing runs after a crash");
    assert.ok(api.server.lines.some((line) => line.level === "error" && line.text.includes("boom")));

    mode("serve");
    await api.server.start(false); // Run again after the crash
    await waitFor("running again", () => (api.server.state.phase === "running" ? true : undefined), 20_000);
    await api.server.stop();
    await waitFor("stopped again", () => (api.server.state.phase === "stopped" ? true : undefined), 20_000);
  });

  (project ? suite : suite.skip)("with a real project and the real vector CLI", () => {
    let operations: OperationInfo[];
    const find = (name: string) => {
      const found = operations.find((item) => item.name === name);
      assert.ok(found, `${name} is listed; the app has ${operations.map((item) => item.name).join(", ")}`);
      return found;
    };

    suiteSetup(async function () {
      this.timeout(180_000);
      await vscode.commands.executeCommand("vector2api.refresh");
      operations = await waitFor("vector explain", () => api.state.app?.operations, 150_000);
    });

    test("the workspace is the project", () => {
      const same = (text: string) => (process.platform === "win32" ? path.resolve(text).toLowerCase() : path.resolve(text));
      assert.strictEqual(same(api.state.projectRoot ?? ""), same(project ?? ""));
    });

    test("the Operations view lists units, then their routes, declared ones included", () => {
      const units = api.tree.getChildren();
      const names = units.map((node) => (node.kind === "unit" ? node.unit.name : ""));
      assert.ok(names.includes("Items"), `units: ${names.join(", ")}`);
      const items = units.find((node) => node.kind === "unit" && node.unit.name === "Items");
      const children = api.tree.getChildren(items).map((node) => (node.kind === "operation" ? node.operation.name : ""));
      for (const name of ["Items.recent", "Items.one", "Items.create", "Items.change", "Items.remove", "Items.note"]) {
        assert.ok(children.includes(name), `${name} in the Items unit: ${children.join(", ")}`);
      }
      const one = api.tree.getTreeItem({ kind: "operation", operation: find("Items.one") });
      assert.match(String(one.description), /Rust/);
      const note = api.tree.getTreeItem({ kind: "operation", operation: find("Items.note") });
      assert.doesNotMatch(String(note.description), /Rust/);
    });

    test("declared routes say what they are and that they run in Rust", () => {
      assert.strictEqual(find("Items.recent").native_page, true);
      assert.strictEqual(find("Items.one").native_row, "get");
      assert.strictEqual(find("Items.create").native_row, "create");
      assert.strictEqual(find("Items.change").native_row, "update");
      assert.strictEqual(find("Items.remove").native_row, "delete");
      assert.strictEqual(find("Items.note").native_row, null);
      assert.deepStrictEqual(find("Items.one").params.path.length, 1);
      assert.strictEqual(find("Items.create").params.body, true);
    });

    for (const [name, text] of [
      ["Items.one", "one = query("],
      ["Items.note", "async def note"],
    ]) {
      test(`Go to code opens ${name} at its line`, async function () {
        this.timeout(30_000);
        const operation = find(name);
        assert.ok(operation.source, `${name} has a source`);
        await vscode.commands.executeCommand("vector2api.goToOperation", operation);
        const editor = await waitFor("an editor", () => vscode.window.activeTextEditor, 10_000);
        const line = editor.document.lineAt(editor.selection.active.line).text;
        const shown = [line, ...[1, 2, 3].map((more) => editor.document.lineAt(Math.min(editor.document.lineCount - 1, editor.selection.active.line + more)).text)];
        assert.ok(shown.some((item) => item.includes(text)), `${name} opened at: ${shown.join(" | ")}`);
      });
    }

    test("the hover on a declared route explains it, with Rust", async function () {
      this.timeout(30_000);
      const operation = find("Items.one");
      const source = operation.source;
      assert.ok(source);
      const file = vscode.Uri.file(path.isAbsolute(source.file) ? source.file : path.join(project ?? "", source.file));
      const hovers = await vscode.commands.executeCommand<vscode.Hover[]>(
        "vscode.executeHoverProvider",
        file,
        new vscode.Position(source.line - 1, 6),
      );
      const text = hovers
        .flatMap((hover) => hover.contents)
        .map((item) => (typeof item === "string" ? item : "value" in item ? item.value : ""))
        .join("\n");
      assert.match(text, /Items\.one/);
      assert.match(text, /no Python/);
    });

    test("Copy as curl copies the route, with the token from $VECTOR_TOKEN only when it needs one", async () => {
      await vscode.commands.executeCommand("vector2api.copyCurl", find("Items.create"));
      const text = await vscode.env.clipboard.readText();
      assert.match(text, /^curl --http3 -X POST 'https:\/\/localhost:\d+\/items'/);
      assert.match(text, /--data-raw/);
      assert.doesNotMatch(text, /VECTOR_TOKEN/, "a public route needs no token");
    });

    test("Check runs vector check and leaves no problems for a clean app", async function () {
      this.timeout(120_000);
      await vscode.commands.executeCommand("vector2api.check");
      const ours = vscode.languages
        .getDiagnostics()
        .flatMap(([, list]) => list)
        .filter((item) => item.source === "Vector2API");
      assert.deepStrictEqual(ours.map((item) => item.message), []);
    });

    test("Debug adds one launch configuration (and does not start without the debugger)", async function () {
      this.timeout(30_000);
      const folder = vscode.workspace.workspaceFolders?.[0];
      assert.ok(folder);
      await vscode.commands.executeCommand("vector2api.debug");
      await vscode.commands.executeCommand("vector2api.debug");
      const configurations = vscode.workspace
        .getConfiguration("launch", folder.uri)
        .get<Array<Record<string, unknown>>>("configurations", []);
      const ours = configurations.filter((item) => item.name === "Vector2API: dev");
      assert.strictEqual(ours.length, 1, "added once");
      assert.strictEqual(ours[0].type, "debugpy");
      assert.deepStrictEqual(ours[0].args, ["dev", "app.py"]);
      assert.ok(ours[0].module === "vector2.cli.main" || typeof ours[0].program === "string");
      assert.ok(fs.existsSync(path.join(folder.uri.fsPath, ".vscode", "launch.json")));
    });

    test("Call in Vector Studio opens the Studio", async function () {
      this.timeout(30_000);
      await vscode.commands.executeCommand("vector2api.callOperation", find("Items.create"));
      await waitFor("the Studio tab", studioTab, 10_000);
    });
  });
});
