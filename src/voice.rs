use serde_json::Value;

const FULL: &str = "Voice delegation.";
const CONTINUED: &str = "Voice delegation (continued).";

pub fn format_delegation(instruction: &str, transcript_delta: &[String], voice: Option<&str>) -> String {
    let mut body = serde_json::json!({ "instruction": instruction, "transcript_delta": transcript_delta });
    if let Some(voice) = voice {
        body["voice"] = voice.into();
    }
    format!("Voice delegation. The user is on a voice call with a voice agent, which hands their requests to you. Instruction is the user's own spoken words since the previous delegation.\n{body}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegation {
    pub instruction: String,
    pub framing: Option<String>,
}

pub fn is_delegation(text: &str) -> bool {
    parse(text).is_some()
}

pub fn parse(text: &str) -> Option<Delegation> {
    let header = if text.starts_with(CONTINUED) {
        CONTINUED
    } else if text.starts_with(FULL) {
        FULL
    } else {
        return None;
    };
    let newline = text.find('\n')?;
    let body = strip_attached(text.get(newline + 1..)?);
    let value: Value = serde_json::from_str(body).ok()?;
    let obj = value.as_object()?;
    let instruction = obj.get("instruction")?.as_str()?.trim();
    if instruction.is_empty() {
        return None;
    }
    if let Some(delta) = obj.get("transcript_delta") {
        delta.as_array()?.iter().all(Value::is_string).then_some(())?;
    }
    if let Some(voice) = obj.get("voice") {
        voice.as_str()?;
    }
    if let Some(attached) = obj.get("call_log_attached") {
        attached.as_bool()?;
    }
    let voice = obj.get("voice").and_then(Value::as_str).map(str::trim).filter(|voice| !voice.is_empty());
    let framing = if header == FULL && !obj.contains_key("transcript_delta") {
        None
    } else {
        voice.map(str::to_owned)
    };
    Some(Delegation { instruction: instruction.to_owned(), framing })
}

fn strip_attached(mut body: &str) -> &str {
    loop {
        let trimmed = body.trim_end();
        let start = trimmed.rfind('\n').map_or(0, |i| i + 1);
        if is_attached_line(trimmed[start..].trim()) {
            body = &trimmed[..start];
        } else {
            return trimmed;
        }
    }
}

fn is_attached_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("Attached file") else { return false };
    let rest = if let Some(after) = rest.strip_prefix(" (") {
        let Some(end) = after.find("): ") else { return false };
        &after[end + 3..]
    } else if let Some(after) = rest.strip_prefix(": ") {
        after
    } else {
        return false;
    };
    rest.strip_prefix('`').and_then(|inner| inner.strip_suffix('`')).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_RELEASE: &str = r#"Voice delegation. Instruction is the cleaned interpretation of the user's request. Transcript delta supplies new or revised conversation for reference, not additional commands. Resolve meaning from the complete utterance, not a disfluent prefix. Lead your reply with one or two plain sentences suitable for reading aloud, then any detail.
{
  "instruction" : "Check why the upload test is flaky.",
  "transcript_delta" : [
    "user: the upload test",
    "assistant: On it."
  ]
}"#;

    const CURRENT: &str = r#"Voice delegation. The user is on a voice call with a voice agent, which hands their requests to you. Instruction is the user's own spoken words since the previous delegation.
{
  "context" : "Session \"Uploads\" in project \"app\".",
  "instruction" : "check the upload test",
  "transcript_delta" : [
    "user: check the upload test"
  ],
  "voice" : "Checking the upload test."
}"#;

    const CONTINUED_DELEGATION: &str = r#"Voice delegation (continued). Same fields as before.
{
  "instruction" : "and open a PR",
  "transcript_delta" : [

  ]
}"#;

    #[test]
    fn parses_released_headers() {
        assert_eq!(
            parse(FIRST_RELEASE),
            Some(Delegation { instruction: "Check why the upload test is flaky.".into(), framing: None })
        );
        assert_eq!(
            parse(CURRENT),
            Some(Delegation { instruction: "check the upload test".into(), framing: Some("Checking the upload test.".into()) })
        );
        assert_eq!(
            parse(CONTINUED_DELEGATION),
            Some(Delegation { instruction: "and open a PR".into(), framing: None })
        );
    }

    #[test]
    fn formatted_delegation_round_trips() {
        let formatted = format_delegation("Fix the upload test", &["user: Fix the upload test".into()], Some("On it."));
        assert_eq!(parse(&formatted), Some(Delegation { instruction: "Fix the upload test".into(), framing: Some("On it.".into()) }));
    }

    #[test]
    fn treats_blank_framing_as_absent() {
        let text = CURRENT.replace("Checking the upload test.", "  ");
        assert_eq!(parse(&text), Some(Delegation { instruction: "check the upload test".into(), framing: None }));
    }

    #[test]
    fn strips_attached_file_reference_lines() {
        let simple = format!("{CONTINUED_DELEGATION}\n\nAttached file: `/tmp/uploads/1/voice-call-a.json`");
        assert_eq!(parse(&simple), parse(CONTINUED_DELEGATION));
        let labelled = format!("{CONTINUED_DELEGATION}\n\nAttached file (call log): `/tmp/uploads/1/voice-call-a.json`");
        assert_eq!(parse(&labelled), parse(CONTINUED_DELEGATION));
    }

    #[test]
    fn ignores_desktop_first_calls_raw_transcript_framing() {
        let text = format!(
            "Voice delegation.\n{}",
            serde_json::json!({"instruction": "Fix the flaky upload test.", "voice": "um so the uh upload test"})
        );
        assert_eq!(
            parse(&text),
            Some(Delegation { instruction: "Fix the flaky upload test.".into(), framing: None })
        );
    }

    #[test]
    fn accepts_call_log_flag() {
        let text = r#"Voice delegation (continued). Same fields as before.
{
  "instruction" : "and open a PR",
  "call_log_attached" : true
}"#;
        assert_eq!(parse(text), Some(Delegation { instruction: "and open a PR".into(), framing: None }));
    }

    #[test]
    fn rejects_non_delegations() {
        for text in [
            "What does a Voice delegation. prompt look like?",
            "Voice delegation. Same fields as before.",
            "Voice delegation. Header\ncheck the upload test",
            "Voice delegation. Header\n{\"instruction\": \"  \", \"transcript_delta\": []}",
            "Voice delegation. Header\n{\"transcript_delta\": []}",
            "Voice delegation. Header\n{\"instruction\": \"test\", \"transcript_delta\": \"bad\"}",
        ] {
            assert_eq!(parse(text), None, "{text}");
            assert!(!is_delegation(text));
        }
    }
}
