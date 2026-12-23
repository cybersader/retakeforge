#!/usr/bin/env node
// node scripts/alignment-excerpt.mjs [--scope ux] [--ids P03,P04] [--max 4]
// Filters intersect. Explicit IDs set the order; otherwise use canonical order.
import { readFileSync } from "node:fs";
import { parseArgs } from "node:util";

const read = (name) => readFileSync(new URL(`../knowledge-base/03-reference/${name}.md`, import.meta.url), "utf8");
const budgets = { "first-principles": 100, terminology: 100, "anti-patterns": 80 };

function checkBudgets() {
  for (const [name, limit] of Object.entries(budgets)) {
    const text = read(name);
    const lines = text ? text.split("\n").length - Number(text.endsWith("\n")) : 0;
    console.log(`${name}.md: ${lines} lines (limit ${limit})${lines > limit ? " OVER" : ""}`);
    if (lines > limit) process.exitCode = 1;
  }
}

function excerpt({ scope, ids, max = "4" }) {
  if (!/^[1-9]\d*$/.test(max) || !Number.isSafeInteger(Number(max))) {
    throw new Error("--max must be a positive integer");
  }
  const source = read("first-principles");
  const revision = source.match(/^revision:[ \t]*(\S+)[ \t]*$/m)?.[1];
  if (!revision) throw new Error("Missing revision in first-principles.md");

  const rules = new Map();
  for (const row of source.split(/\r?\n/)) {
    const match = row.match(/^\|\s*(P\d{2})\s*\|([^|]+)\|/);
    if (!match) continue;
    const [, id, scopes] = match;
    if (rules.has(id)) throw new Error(`Duplicate principle ID: ${id}`);
    rules.set(id, { row, scopes: scopes.split(",").map((s) => s.trim()) });
  }
  const requested = ids === undefined ? rules.keys() : new Set(ids.split(",").map((s) => s.trim()));
  const selected = [];
  for (const id of requested) {
    const rule = rules.get(id);
    if (!rule) throw new Error(`Unknown principle ID: ${id}`);
    if (scope === undefined || rule.scopes.includes(scope)) selected.push(rule.row);
  }
  if (!selected.length) throw new Error(`No matching principles for scope: ${scope ?? "all"}`);

  console.log(`## Alignment Block

Revision: ${revision}

| ID | Scope | Rule | Exception | Evidence |
| --- | --- | --- | --- | --- |
${selected.slice(0, Number(max)).join("\n")}

Check \`terminology.md\` and \`anti-patterns.md\` in \`knowledge-base/03-reference/\`.
Flag conflicting requirements before building; return how the result satisfies these rules.`);
}

try {
  const { values } = parseArgs({ options: {
    scope: { type: "string" }, ids: { type: "string" }, max: { type: "string" },
    "check-budgets": { type: "boolean" },
  } });
  if (values["check-budgets"]) checkBudgets();
  else excerpt(values);
} catch (error) {
  console.error(`alignment-excerpt: ${error.message}`);
  process.exitCode = 1;
}
