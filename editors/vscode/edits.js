// @ts-check
// Changes to documents, as `vector2-studio` asks for them. It decides what may
// change; here a text is only compared once more and replaced.
"use strict";
const vscode = require("vscode");

const range = (r) => new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);

/**
 * One undoable change of all files, then they are saved, so the check sees it.
 * False: a file is not the one that was checked, and nothing was changed.
 */
async function apply({ label, files }) {
  const documents = [];
  try {
    for (const file of files) documents.push(await vscode.workspace.openTextDocument(vscode.Uri.parse(file.uri)));
  } catch {
    return false;
  }
  // Nothing is awaited between this look and the change.
  if (files.some((file, at) => documents[at].isDirty || documents[at].getText() !== file.expect)) return false;
  const edit = new vscode.WorkspaceEdit();
  files.forEach((file, at) => {
    for (const one of file.edits) edit.replace(documents[at].uri, range(one.range), one.newText);
  });
  if (!(await vscode.workspace.applyEdit(edit))) return false;
  const saved = await Promise.all(documents.map((document) => document.save()));
  if (saved.includes(false)) vscode.window.showWarningMessage(`${label}: changed but not saved. Save it yourself.`);
  return true;
}

module.exports = { apply, range };
