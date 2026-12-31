mod evidence;

use super::{OVERLAY, TestResult, audit, json_response, lookup, published, refresh, status};
use serde_json::json;
use std::fs;

const BROKEN: &str =
    "\n[[entries]]\nnamespace = \"global\"\nskill_id = \"pdf-extract\"\naliases = [\"ghost\"]\n";

#[test]
fn duplicate_missing_digest_quarantines_both_and_preserves_sibling() -> TestResult {
    let sandbox = published()?;
    let sibling = "---\nname: second\ndescription: Other skill\nkeywords: [second]\n---\nBody\n";
    sandbox.write(".agents/skills/second/SKILL.md", sibling)?;
    let raw = fs::read_to_string(sandbox.path().join(OVERLAY))?;
    let second_digest = super::super::digest(sibling.as_bytes());
    sandbox.write(OVERLAY, format!("{raw}{BROKEN}\n[[entries]]\nnamespace = \"global\"\nskill_id = \"second\"\nexpected_text_digest = \"{second_digest}\"\naliases = [\"frobulate\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 1\n"))?;

    let index = refresh(&sandbox)?;
    let hits = lookup(&sandbox, "frizzle")?;
    let sibling_hits = lookup(&sandbox, "frobulate")?;
    let report = audit(&sandbox)?;
    let rejected = &report["overlay"]["quarantined"];

    assert_eq!(index["active_aliases"], 1);
    assert_eq!(hits, json!([]));
    assert_eq!(sibling_hits[0]["skill_id"], "second");
    assert_eq!(rejected.as_array().map(Vec::len), Some(2));
    assert_eq!(rejected[0]["reason_code"], "DUPLICATE_ENTRY_KEY");
    assert_eq!(rejected[1]["reason_code"], "DUPLICATE_ENTRY_KEY");
    Ok(())
}

#[test]
fn malformed_records_cannot_disappear_in_export_or_import() -> TestResult {
    let sandbox = published()?;
    let path = sandbox.path().join(OVERLAY);
    let raw = fs::read_to_string(&path)? + BROKEN;
    fs::write(&path, &raw)?;
    let before = status(&sandbox)?;

    let export = sandbox.run(&[
        "library",
        "aliases",
        "export",
        "--out",
        "../export.toml",
        "--json",
    ])?;
    let plan = sandbox.run(&[
        "library",
        "aliases",
        "import",
        "--file",
        "../config/skill-issue/aliases.toml",
        "--plan",
        "--json",
    ])?;
    let after = status(&sandbox)?;
    let on_disk = fs::read_to_string(path)?;
    let output_exists = sandbox.path().join("export.toml").try_exists()?;

    assert_eq!(export.status.code(), Some(2));
    assert_eq!(plan.status.code(), Some(2));
    assert!(!output_exists);
    assert_eq!(after["quarantined"], before["quarantined"]);
    assert_eq!(on_disk, raw);
    Ok(())
}

#[test]
fn json_approval_outside_signed_toml_range_refused_before_write() -> TestResult {
    let sandbox = published()?;
    let before = status(&sandbox)?;
    let raw = fs::read(sandbox.path().join(OVERLAY))?;
    let mut imported = json!({"schema_version":1,"entries":[{
        "namespace":"global","skill_id":"pdf-extract","aliases":["overflow"],
        "expected_text_digest":before["active"][0]["expected_text_digest"],
        "evidence_status":"operator_reviewed_untested","approved_at_ms":i64::MAX
    }]});
    let args = [
        "library",
        "aliases",
        "import",
        "--file",
        "../input.json",
        "--plan",
        "--json",
    ];
    sandbox.write("input.json", imported.to_string())?;
    let max = sandbox.run(&args)?;
    imported["entries"][0]["approved_at_ms"] = json!(i64::MAX as u64 + 1);
    sandbox.write("input.json", imported.to_string())?;

    let over = sandbox.run(&args)?;
    let err = json_response(&over)?;
    let after = fs::read(sandbox.path().join(OVERLAY))?;
    let hits = lookup(&sandbox, "frizzle")?;
    let indexed = refresh(&sandbox)?;

    assert_eq!(max.status.code(), Some(0));
    assert_eq!(over.status.code(), Some(2));
    assert_eq!(err["error"]["code"], "INVALID_ARGS");
    assert_eq!(after, raw);
    assert_eq!(hits[0]["skill_id"], "pdf-extract");
    assert_eq!(indexed["alias_set_digest"], before["alias_set_digest"]);
    Ok(())
}
