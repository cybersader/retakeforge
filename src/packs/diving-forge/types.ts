import type { ReviewPack, TakeGroup } from "../registry";

export const boards = ["1m", "3m", "5m", "7.5m", "10m", "dryland"] as const;
export type DivingBoard = typeof boards[number];
export type DivingNoteInput = { dive_code: string | null; board: DivingBoard | null; note: string | null };
export type DivingNoteData = DivingNoteInput & { code_scheme: "fina" | "custom" | null; dive_label: string | null };

// Compare Unicode scalars in native string order, independent of the device locale.
function compareText(left: string, right: string) {
  const a = Array.from(left), b = Array.from(right);
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const delta = a[i].codePointAt(0)! - b[i].codePointAt(0)!;
    if (delta) return delta;
  }
  return a.length - b.length;
}

export const groupDives: NonNullable<ReviewPack["groupTakes"]> = (takes, lookup) => {
  const groups = new Map<string, { rank: number; code: string; board: number; group: TakeGroup }>();
  // Native review already supplies newest first, then descending Take ID.
  // Keep that order inside each native summary key, including case variants.
  for (const take of takes) {
    const data = lookup(take.take_id) as DivingNoteData | undefined;
    const code = data?.dive_code?.trim() ?? "";
    const folded = code.toLowerCase();
    const board = data?.board;
    const rank = !data ? 3 : !code ? 2 : data.code_scheme === "fina" ? 0 : 1;
    const key = JSON.stringify([rank, folded, board]);
    let entry = groups.get(key);
    if (!entry) {
      const name = board === "dryland" ? "Dryland" : board;
      const title = !data ? "Untagged" : code ? (name ? `${code} (${name})` : code) : name ? `${name} notes` : "Notes only";
      entry = { rank, code: folded, board: board ? boards.indexOf(board) : boards.length,
        group: { title, subtitle: data?.dive_label ?? undefined, takes: [] } };
      groups.set(key, entry);
    }
    entry.group.takes.push(take);
  }
  return [...groups.values()].sort((a, b) => a.rank - b.rank || compareText(a.code, b.code) || a.board - b.board)
    .map(entry => entry.group);
};

const directions = ["Forward", "Back", "Reverse", "Inward"];
const positions = ["Straight", "Pike", "Tuck", "Free"];

/** Preview the numbering grammar, not competition eligibility. Rust owns the saved label. */
export function parseFinaDiveCodePreview(raw: string): string | null {
  if (!/^(?:[1-4][01][1-9]|5[1-4][1-9][1-9]|6[1-3][0-9][1-9]?)[A-Da-d]$/.test(raw)) return null;
  const code = raw.toUpperCase();
  const armstand = code[0] === "6";
  const ordinary = !armstand && code[0] !== "5";
  const prefix = armstand ? "Armstand " : ordinary && code[1] === "1" ? "Flying " : "";
  const direction = directions[Number(code[ordinary ? 0 : 1]) - 1];
  const turns = Number(code[2]) / 2;
  const rotation = turns === 0 ? "Cutthrough" : turns === 0.5 ? "Dive" : `${turns} Somersault${turns === 1 ? "" : "s"}`;
  const twists = code.length === 5 ? Number(code[3]) / 2 : 0;
  const twist = twists ? ` ${twists} Twist${twists > 1 ? "s" : ""}` : "";
  const position = positions[code.charCodeAt(code.length - 1) - 65];
  return `${prefix}${direction} ${rotation}${twist} ${position}`;
}

// HTML maxLength counts UTF-16 units, unlike the native Unicode scalar limit.
export const scalarCount = (text: string) => [...text.trim()].length;

function validText(value: unknown, note: boolean) {
  if (value === null) return true;
  if (typeof value !== "string") return false;
  const text = note ? value.replace(/\r\n/g, "\n") : value;
  const forbidden = note ? /[\p{Cc}\p{Cs}]/u.test(text.replace(/\n/g, "")) : /[\p{Cc}\p{Cs}\p{Zl}\p{Zp}]/u.test(text);
  return !forbidden && scalarCount(text) <= (note ? 500 : 24);
}

export function isDivingInput(value: Record<string, unknown>): value is DivingNoteInput {
  const { dive_code, board, note } = value;
  return Object.keys(value).length === 3 && validText(dive_code, false) && validText(note, true) &&
    (board === null || boards.some(b => b === board)) &&
    !!(board || (typeof dive_code === "string" && dive_code.trim()) || (typeof note === "string" && note.trim()));
}

export function normalizeDraft(input: DivingNoteInput): DivingNoteInput | null {
  if (!isDivingInput(input)) return null;
  const code = input.dive_code?.trim() || null;
  return { dive_code: code && parseFinaDiveCodePreview(code) ? code.toUpperCase() : code,
    board: input.board, note: input.note?.replace(/\r\n/g, "\n").trim() || null };
}

export function isDivingData(value: Record<string, unknown>): value is DivingNoteData {
  const { dive_code, board, note, code_scheme, dive_label } = value;
  const input = { dive_code, board, note };
  if (Object.keys(value).length !== 5 || !isDivingInput(input)) return false;
  const normalized = normalizeDraft(input);
  if (!normalized || normalized.dive_code !== dive_code || normalized.note !== note) return false;
  const label = input.dive_code && parseFinaDiveCodePreview(input.dive_code);
  return code_scheme === (label ? "fina" : input.dive_code ? "custom" : null) && dive_label === label;
}
