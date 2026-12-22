// Validate an AsyncAPI document with the official @asyncapi/parser. usage: node asyncapi-validate.cjs doc.json
// Needs NODE_PATH to point at a node_modules that has @asyncapi/parser. Prints one JSON line; exit 1 on errors.
const fs = require("fs");
const { Parser } = require("@asyncapi/parser");

(async () => {
  const text = fs.readFileSync(process.argv[2], "utf8");
  const parser = new Parser();
  const { document, diagnostics } = await parser.parse(text);
  const errors = diagnostics.filter((d) => d.severity === 0).map((d) => ({ code: d.code, message: d.message }));
  const warnings = diagnostics.filter((d) => d.severity === 1).length;
  console.log(JSON.stringify({ errors, warnings, channels: document ? document.channels().all().length : 0 }));
  process.exit(errors.length ? 1 : 0);
})().catch((error) => {
  console.log(JSON.stringify({ errors: [{ code: "crash", message: String(error) }] }));
  process.exit(2);
});
