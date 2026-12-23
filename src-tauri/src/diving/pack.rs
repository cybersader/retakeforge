//! Optional Private Review vocabulary. No recorder, storage or UI dependencies.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PACK_ID: &str = "diving-forge";
pub const PACK_NAME: &str = "Diving Forge";
pub const PACK_SUMMARY: &str = "Opt-in dive numbers, boards, and coach notes inside Private Review";
pub const MAX_DIVE_CODE_LEN: usize = 24;
pub const MAX_NOTE_LEN: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveCodeScheme {
    Fina,
    Custom,
}

// Declaration order is also the board order in the By dive view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DivingBoard {
    #[serde(rename = "1m")]
    Springboard1m,
    #[serde(rename = "3m")]
    Springboard3m,
    #[serde(rename = "5m")]
    Platform5m,
    #[serde(rename = "7.5m")]
    Platform7_5m,
    #[serde(rename = "10m")]
    Platform10m,
    #[serde(rename = "dryland")]
    Dryland,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DivingNoteInput {
    pub dive_code: Option<String>,
    pub board: Option<DivingBoard>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DivingNoteData {
    pub dive_code: Option<String>,
    pub code_scheme: Option<DiveCodeScheme>,
    pub dive_label: Option<String>,
    pub board: Option<DivingBoard>,
    pub note: Option<String>,
}

/// Recognize the numbering grammar, not eligibility for a particular competition.
pub fn parse_fina_dive_code(raw: &str) -> Option<(String, String)> {
    if !matches!(raw.len(), 4 | 5) || !raw.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let code = raw.to_ascii_uppercase();
    let (suffix, digits) = code.as_bytes().split_last()?;
    let position = match suffix {
        b'A' => "Straight",
        b'B' => "Pike",
        b'C' => "Tuck",
        b'D' => "Free",
        _ => return None,
    };
    let (prefix, direction, turns, twists) = match *digits {
        [d @ b'1'..=b'4', flying @ b'0'..=b'1', s @ b'1'..=b'9'] => {
            (if flying == b'1' { "Flying " } else { "" }, d, s, None)
        }
        [b'5', d @ b'1'..=b'4', s @ b'1'..=b'9', t @ b'1'..=b'9'] => ("", d, s, Some(t)),
        [b'6', d @ b'1'..=b'3', s @ b'0'..=b'9'] => ("Armstand ", d, s, None),
        [b'6', d @ b'1'..=b'3', s @ b'0'..=b'9', t @ b'1'..=b'9'] => ("Armstand ", d, s, Some(t)),
        _ => return None,
    };
    let direction = ["Forward", "Back", "Reverse", "Inward"][(direction - b'1') as usize];
    let somersaults = [
        "Cutthrough",
        "Dive",
        "1 Somersault",
        "1.5 Somersaults",
        "2 Somersaults",
        "2.5 Somersaults",
        "3 Somersaults",
        "3.5 Somersaults",
        "4 Somersaults",
        "4.5 Somersaults",
    ][(turns - b'0') as usize];
    let twists = twists.map_or("", |t| {
        [
            " 0.5 Twist",
            " 1 Twist",
            " 1.5 Twists",
            " 2 Twists",
            " 2.5 Twists",
            " 3 Twists",
            " 3.5 Twists",
            " 4 Twists",
            " 4.5 Twists",
        ][(t - b'1') as usize]
    });
    Some((
        code,
        format!("{prefix}{direction} {somersaults}{twists} {position}"),
    ))
}

fn text(raw: Option<String>, limit: usize, multiline: bool) -> Result<Option<String>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let raw = if multiline {
        raw.replace("\r\n", "\n")
    } else {
        raw
    };
    if raw.chars().any(|c| {
        (c.is_control() && !(multiline && c == '\n'))
            || (!multiline && matches!(c, '\u{2028}' | '\u{2029}'))
    }) {
        return Err("Unsupported control character.".into());
    }
    let trimmed = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.chars().count() > limit {
        return Err(format!("Use at most {limit} characters."));
    }
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

impl DivingNoteInput {
    fn normalize(self) -> Result<DivingNoteData, String> {
        let dive_code = text(self.dive_code, MAX_DIVE_CODE_LEN, false)?;
        let note = text(self.note, MAX_NOTE_LEN, true)?;
        if dive_code.is_none() && self.board.is_none() && note.is_none() {
            return Err("Enter a dive number, board or note.".into());
        }
        let (dive_code, code_scheme, dive_label) = match dive_code {
            Some(raw) => match parse_fina_dive_code(&raw) {
                Some((code, label)) => (Some(code), Some(DiveCodeScheme::Fina), Some(label)),
                None => (Some(raw), Some(DiveCodeScheme::Custom), None),
            },
            None => (None, None, None),
        };
        Ok(DivingNoteData {
            dive_code,
            code_scheme,
            dive_label,
            board: self.board,
            note,
        })
    }
}

pub fn normalize_annotation(raw: Value) -> Result<Value, String> {
    if !raw.is_object() {
        return Err("Expected an annotation object.".into());
    }
    let input: DivingNoteInput =
        serde_json::from_value(raw).map_err(|_| "Invalid annotation fields.")?;
    serde_json::to_value(input.normalize()?).map_err(|_| "Invalid annotation.".into())
}

/// Disk data includes derived fields. Never trust a stored label or scheme on its own.
pub fn valid_annotation(data: &Value) -> bool {
    let Ok(stored) = serde_json::from_value::<DivingNoteData>(data.clone()) else {
        return false;
    };
    let input = DivingNoteInput {
        dive_code: stored.dive_code,
        board: stored.board,
        note: stored.note,
    };
    input
        .normalize()
        .ok()
        .and_then(|v| serde_json::to_value(v).ok())
        .as_ref()
        == Some(data)
}

pub const SUMMARY_STEM: &str = "retakeforge-diving-notes";
const HEADER: &str = "take_id,created_at_utc,duration_ms,trimmed,trim_start_ms,trim_end_ms,dive_code,code_scheme,dive_label,board,note,annotation_revision,annotation_updated_at_utc";

/// Only the portable projection crosses the pack boundary. In particular no
/// release status, object names, media grants or library paths are inputs.
#[derive(Clone, Serialize)]
pub struct SummaryTakeEntry {
    pub take_id: String,
    pub created_at_utc: String,
    pub duration_ms: u64,
    pub trimmed: bool,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    #[serde(flatten)]
    pub data: DivingNoteData,
    pub annotation_revision: u64,
    pub annotation_updated_at_utc: String,
}

fn by_dive(rows: &mut [SummaryTakeEntry]) {
    use std::cmp::Reverse;
    rows.sort_by_cached_key(|row| {
        let data = &row.data;
        let code = data.dive_code.as_deref().unwrap_or_default();
        // Canonical FINA codes start with their group digit.
        let group = match data.code_scheme {
            Some(DiveCodeScheme::Fina) => 0,
            Some(DiveCodeScheme::Custom) => 1,
            None => 2,
        };
        (
            group,
            code.to_lowercase(),
            data.board.is_none(),
            data.board,
            Reverse(chrono::DateTime::parse_from_rfc3339(&row.created_at_utc).ok()),
            Reverse(row.take_id.clone()),
        )
    });
}

pub fn summary_json(
    mut entries: Vec<SummaryTakeEntry>,
    exported_at_utc: &str,
) -> serde_json::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Summary<'a> {
        schema: &'static str,
        pack_id: &'static str,
        exported_at_utc: &'a str,
        clip_count: usize,
        entries: Vec<SummaryTakeEntry>,
    }
    by_dive(&mut entries);
    let mut bytes = serde_json::to_vec_pretty(&Summary {
        schema: "retakeforge.diving-notes.v1",
        pack_id: PACK_ID,
        exported_at_utc,
        clip_count: entries.len(),
        entries,
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn csv_text(out: &mut String, text: &str) {
    let dangerous = |s: &str| s.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let quote = text.contains([',', '"', '\r', '\n']);
    if quote {
        out.push('"');
    }
    if dangerous(text)
        || dangerous(text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
    {
        out.push('\'');
    }
    for c in text.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    if quote {
        out.push('"');
    }
}

pub fn summary_csv(mut entries: Vec<SummaryTakeEntry>) -> serde_json::Result<Vec<u8>> {
    by_dive(&mut entries);
    let mut out = format!("{HEADER}\r\n");
    for entry in entries {
        // Use the same serialized names, enum spellings and nulls as JSON.
        let row = serde_json::to_value(entry)?;
        for (i, field) in HEADER.split(',').enumerate() {
            if i != 0 {
                out.push(',');
            }
            match &row[field] {
                Value::Null => (),
                Value::String(s) => csv_text(&mut out, s),
                other => out.push_str(&other.to_string()),
            }
        }
        out.push_str("\r\n");
    }
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: &str, code: &str, board: Option<&str>, second: u8) -> SummaryTakeEntry {
        let data =
            normalize_annotation(json!({"dive_code":code,"board":board,"note":"Coach"})).unwrap();
        SummaryTakeEntry {
            take_id: id.into(),
            created_at_utc: format!("2026-12-18T10:00:{second:02}Z"),
            duration_ms: 1234,
            trimmed: true,
            trim_start_ms: 100,
            trim_end_ms: 1100,
            data: serde_json::from_value(data).unwrap(),
            annotation_revision: 2,
            annotation_updated_at_utc: "2026-12-18T11:00:00Z".into(),
        }
    }

    #[test]
    fn summaries_have_a_portable_schema_and_identical_dive_order() {
        let mut rows = vec![
            row("a", "", None, 5),
            row("b", "", Some("dryland"), 4),
            row("c", "Zebra", Some("1m"), 6),
            row("d", "alpha", None, 3),
            row("e", "ALPHA", Some("10m"), 1),
            row("f", "610A", None, 1),
            row("g", "5132D", Some("1m"), 3),
            row("h", "105B", Some("10m"), 2),
            row("i", "105B", Some("7.5m"), 2),
            row("j", "105B", Some("3m"), 1),
            row("k", "105B", Some("3m"), 2),
            row("l", "105B", Some("3m"), 2),
            row("m", "101A", Some("5m"), 1),
        ];
        let now = "2026-12-18T12:00:00Z";
        let bytes = summary_json(rows.clone(), now).unwrap();
        assert!(bytes.ends_with(b"\n"));
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc.as_object().unwrap().len(), 5);
        assert_eq!(doc["schema"], "retakeforge.diving-notes.v1");
        assert_eq!(doc["pack_id"], PACK_ID);
        assert_eq!(doc["exported_at_utc"], now);
        assert_eq!(doc["clip_count"], rows.len());
        assert_eq!(
            doc["entries"][0],
            json!({
                "take_id":"m", "created_at_utc":"2026-12-18T10:00:01Z", "duration_ms":1234,
                "trimmed":true, "trim_start_ms":100, "trim_end_ms":1100, "dive_code":"101A",
                "code_scheme":"fina", "dive_label":"Forward Dive Straight", "board":"5m", "note":"Coach",
                "annotation_revision":2, "annotation_updated_at_utc":"2026-12-18T11:00:00Z"
            })
        );
        let ids: String = doc["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["take_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, "mlkjihgfedcba");
        rows.reverse();
        assert_eq!(summary_json(rows.clone(), now).unwrap(), bytes);
        let csv = String::from_utf8(summary_csv(rows).unwrap()).unwrap();
        assert_eq!(csv.lines().next().unwrap(), HEADER);
        assert_eq!(
            csv.lines()
                .skip(1)
                .map(|s| s.chars().next().unwrap())
                .collect::<String>(),
            ids
        );
    }

    #[test]
    fn csv_neutralizes_before_quoting_without_changing_json() {
        for danger in [
            "=CMD", "+1", "-1", "@SUM", "  =CMD", "\ttext", "\rtext", "\n @SUM",
        ] {
            let mut field = String::new();
            csv_text(&mut field, danger);
            assert_eq!(field.trim_matches('"'), format!("'{danger}"));
        }
        let mut entry = row("a", "=CMD", None, 0);
        entry.data.note = Some("+1, \"two\"\nthree".into());
        entry.data.dive_label = Some("@SUM".into());
        let csv = String::from_utf8(summary_csv(vec![entry.clone()]).unwrap()).unwrap();
        assert_eq!(csv, format!("{HEADER}\r\na,2026-12-18T10:00:00Z,1234,true,100,1100,'=CMD,custom,'@SUM,,\"'+1, \"\"two\"\"\nthree\",2,2026-12-18T11:00:00Z\r\n"));
        let doc: Value =
            serde_json::from_slice(&summary_json(vec![entry], "2026-12-18T12:00:00Z").unwrap())
                .unwrap();
        assert_eq!(doc["entries"][0]["note"], "+1, \"two\"\nthree");
    }

    #[test]
    fn numbers_describe_direction_rotation_and_position() {
        for (code, label) in [
            ("101A", "Forward Dive Straight"),
            ("105b", "Forward 2.5 Somersaults Pike"),
            ("113B", "Flying Forward 1.5 Somersaults Pike"),
            ("215C", "Flying Back 2.5 Somersaults Tuck"),
            ("313C", "Flying Reverse 1.5 Somersaults Tuck"),
            ("405C", "Inward 2.5 Somersaults Tuck"),
            ("413C", "Flying Inward 1.5 Somersaults Tuck"),
            ("5132D", "Forward 1.5 Somersaults 1 Twist Free"),
            ("5231D", "Back 1.5 Somersaults 0.5 Twist Free"),
            ("5499a", "Inward 4.5 Somersaults 4.5 Twists Straight"),
            ("610A", "Armstand Forward Cutthrough Straight"),
            ("612B", "Armstand Forward 1 Somersault Pike"),
            ("6243D", "Armstand Back 2 Somersaults 1.5 Twists Free"),
        ] {
            assert_eq!(
                parse_fina_dive_code(code),
                Some((code.to_ascii_uppercase(), label.into()))
            );
        }
    }

    #[test]
    fn drills_and_unrecognized_numbers_remain_custom() {
        for raw in [
            "3m hurdle",
            "lineup",
            "200A",
            "121A",
            "105E",
            "513D",
            "5531D",
            "5101D",
            "5230D",
            "642B",
            "6120D",
            "１０５Ｂ",
        ] {
            let data = normalize_annotation(json!({"dive_code": format!(" {raw} ")})).unwrap();
            assert_eq!(
                data,
                json!({"dive_code":raw,"code_scheme":"custom","dive_label":null,"board":null,"note":null})
            );
            assert!(valid_annotation(&data));
        }
    }

    #[test]
    fn inputs_are_strict_and_lengths_count_unicode_scalars() {
        for raw in [
            json!(null),
            json!([null, "3m", null]),
            json!({}),
            json!({"dive_code":" ","note":"\n"}),
            json!({"board":"2m"}),
            json!({"note":"ok","code_scheme":"custom"}),
            json!({"dive_code":"105B\n"}),
            json!({"dive_code":"a\u{2028}b"}),
            json!({"note":"a\rb"}),
            json!({"note":"\t"}),
            json!({"dive_code":"🌊".repeat(25)}),
            json!({"note":"🌊".repeat(501)}),
        ] {
            assert!(normalize_annotation(raw).is_err());
        }
        let max =
            normalize_annotation(json!({"dive_code":"🌊".repeat(24),"note":"🌊".repeat(500)}))
                .unwrap();
        assert!(valid_annotation(&max));
        assert_eq!(max["dive_code"], "🌊".repeat(24));
        assert_eq!(max["note"], "🌊".repeat(500));
        let bom = normalize_annotation(
            json!({"dive_code":"\u{feff}105B", "note":"\u{feff} entry \u{feff}"}),
        )
        .unwrap();
        assert_eq!(bom["dive_code"], "105B");
        assert_eq!(bom["code_scheme"], "fina");
        assert_eq!(bom["note"], "entry");
        for board in ["1m", "3m", "5m", "7.5m", "10m", "dryland"] {
            let data = normalize_annotation(json!({"board":board,"dive_code":" "})).unwrap();
            assert_eq!(
                data,
                json!({"dive_code":null,"code_scheme":null,"dive_label":null,"board":board,"note":null})
            );
        }
        let mut data =
            normalize_annotation(json!({"dive_code":" 105b ","note":" good\r\n entry "})).unwrap();
        assert_eq!(data["note"], "good\n entry");
        assert_eq!(data["dive_code"], "105B");
        assert!(valid_annotation(&data));
        data["dive_label"] = json!("spoofed");
        assert!(!valid_annotation(&data));
    }
}
