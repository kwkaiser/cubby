use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;

pub const HEADER: &str = "Voice delegation. The user is on a voice call with a voice agent, which hands their requests to you. Instruction is the user's own spoken words since the previous delegation, transcribed from speech, so it may contain recognition errors and disfluencies: resolve meaning from the complete utterance, not a disfluent prefix. Voice, when present, is how the voice agent framed the request. Transcript delta is the surrounding voice conversation, both sides, for context, not additional commands. The voice agent is not a session: it is separate from you, talks with the user, and can list, read and message every session itself. Context says which session you are and which one the call is attached to. The request may refer to other sessions by an approximate spoken name; look them up first. The voice agent tells the user when a session you start or message finishes, so don't wait for it or promise to report back on it yourself. Lead your reply with one or two plain sentences suitable for reading aloud, then any detail; answer only what was asked, with no unrequested tips. If this arrives while you are already working (a follow-up, nudge, or status check), answer it promptly: a clear status update, the finished result if you have enough, or the precise blocker or input you need; then continue on the fastest safe path.";
pub const CONTINUED_HEADER: &str = "Voice delegation (continued). Same fields as before.";
pub const HEADER_LAPSE: Duration = Duration::from_secs(30 * 60);

const PREFIX: &str = "Voice delegation.";
const CONTINUED_PREFIX: &str = "Voice delegation (continued).";

const GENERIC_WORDS: &[&str] = &[
    "a", "about", "alright", "all", "along", "an", "and", "ask", "asking", "at", "away", "backend", "be", "bit",
    "call", "check", "checking", "cool", "dig", "digging", "do", "doing", "fair", "find", "finding", "for", "get",
    "getting", "give", "go", "going", "good", "got", "gotcha", "great", "hear", "heard", "here", "hmm", "i", "i'll",
    "i'm", "into", "is", "it", "it's", "just", "let", "let's", "look", "looking", "makes", "me", "mm", "moment",
    "nice", "noted", "now", "of", "ok", "okay", "on", "one", "our", "out", "over", "pass", "passing", "peek", "point",
    "quick", "quickly", "real", "right", "second", "see", "seeing", "sec", "send", "sending", "sense", "session",
    "sessions", "so", "sounds", "start", "starting", "still", "sure", "take", "taking", "team", "that", "that's",
    "the", "there", "these", "thing", "this", "those", "to", "totally", "up", "us", "we", "we'll", "what", "what's",
    "will", "with", "work", "working", "yeah", "yep", "yes", "you", "your",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    Full,
    Continued,
}

pub struct Handoff<'a> {
    pub instruction: &'a str,
    pub transcript_delta: &'a [String],
    pub voice: Option<&'a str>,
    pub context: Option<&'a str>,
    pub header: Header,
    pub call_log_attached: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Handoffs {
    sessions: HashMap<String, HandoffMark>,
}

#[derive(Clone, Debug)]
struct HandoffMark {
    at: Instant,
    compaction: Option<String>,
}

impl Handoffs {
    pub fn header(&mut self, session: &str, compaction: Option<&str>, now: Instant) -> Header {
        let header = match self.sessions.get(session) {
            Some(mark) if now.saturating_duration_since(mark.at) <= HEADER_LAPSE && mark.compaction.as_deref() == compaction => Header::Continued,
            _ => Header::Full,
        };
        self.sessions.insert(session.to_owned(), HandoffMark { at: now, compaction: compaction.map(str::to_owned) });
        header
    }
}

pub fn framing(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_lowercase().replace('’', "'");
    lowered
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .any(|word| !word.is_empty() && !GENERIC_WORDS.contains(&word))
        .then_some(trimmed)
}

pub fn format_delegation(instruction: &str, transcript_delta: &[String], voice: Option<&str>) -> String {
    format_handoff(&Handoff {
        instruction,
        transcript_delta,
        voice,
        context: None,
        header: Header::Full,
        call_log_attached: false,
    })
}

pub fn format_handoff(handoff: &Handoff<'_>) -> String {
    let header = match handoff.header {
        Header::Full => HEADER,
        Header::Continued => CONTINUED_HEADER,
    };
    format!("{header}\n{}", json_body(handoff))
}

fn json_body(handoff: &Handoff<'_>) -> String {
    let mut fields: Vec<(&str, String)> = Vec::new();
    if handoff.call_log_attached {
        fields.push(("call_log_attached", "true".into()));
    }
    if let Some(context) = handoff.context.map(str::trim).filter(|context| !context.is_empty()) {
        fields.push(("context", json_string(context)));
    }
    fields.push(("instruction", json_string(handoff.instruction)));
    fields.push(("transcript_delta", json_array(handoff.transcript_delta)));
    if let Some(voice) = handoff.voice.and_then(framing) {
        fields.push(("voice", json_string(voice)));
    }
    let mut out = String::from("{");
    for (index, (key, value)) in fields.iter().enumerate() {
        out.push('\n');
        out.push_str("  ");
        out.push_str(&json_string(key));
        out.push_str(" : ");
        out.push_str(value);
        if index + 1 < fields.len() {
            out.push(',');
        }
    }
    out.push('\n');
    out.push('}');
    out
}

fn json_array(values: &[String]) -> String {
    if values.is_empty() {
        return "[\n\n  ]".into();
    }
    let mut out = String::from("[");
    for (index, value) in values.iter().enumerate() {
        out.push('\n');
        out.push_str("    ");
        out.push_str(&json_string(value));
        if index + 1 < values.len() {
            out.push(',');
        }
    }
    out.push('\n');
    out.push_str("  ]");
    out
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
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
    let continued = text.starts_with(CONTINUED_PREFIX);
    let full = !continued && text.starts_with(PREFIX);
    if !continued && !full {
        return None;
    }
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
    if let Some(context) = obj.get("context") {
        context.as_str()?;
    }
    if let Some(attached) = obj.get("call_log_attached") {
        attached.as_bool()?;
    }
    let voice = obj.get("voice").and_then(Value::as_str).map(str::trim).filter(|voice| !voice.is_empty());
    let framing = if full && !obj.contains_key("transcript_delta") {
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
        let formatted = format_delegation("Fix the upload test", &["user: Fix the upload test".into()], Some("Checking the upload test."));
        assert_eq!(parse(&formatted), Some(Delegation { instruction: "Fix the upload test".into(), framing: Some("Checking the upload test.".into()) }));
        assert!(formatted.starts_with(&format!("{HEADER}\n{{")));
        assert!(HEADER.contains("Instruction is the user's own spoken words since the previous delegation"));
        assert!(HEADER.contains("recognition errors and disfluencies"));
        assert!(HEADER.contains("Voice, when present, is how the voice agent framed the request."));
        assert!(HEADER.contains("Transcript delta is the surrounding voice conversation, both sides, for context"));
        assert!(HEADER.contains("refer to other sessions by an approximate spoken name; look them up first."));
        assert!(!HEADER.contains("cleaned interpretation"));
    }

    #[test]
    fn formats_continued_delegation_with_sorted_pretty_json() {
        let formatted = format_handoff(&Handoff {
            instruction: "Check /tmp/upload",
            transcript_delta: &["user: check /tmp/upload".into(), "assistant: Checking /tmp/upload.".into()],
            voice: Some(" Checking /tmp/upload. "),
            context: Some(" Session \"Uploads\" in project \"app\". "),
            header: Header::Continued,
            call_log_attached: true,
        });
        assert_eq!(
            formatted,
            "Voice delegation (continued). Same fields as before.\n{\n  \"call_log_attached\" : true,\n  \"context\" : \"Session \\\"Uploads\\\" in project \\\"app\\\".\",\n  \"instruction\" : \"Check /tmp/upload\",\n  \"transcript_delta\" : [\n    \"user: check /tmp/upload\",\n    \"assistant: Checking /tmp/upload.\"\n  ],\n  \"voice\" : \"Checking /tmp/upload.\"\n}"
        );
        assert!(!formatted.contains("\\/"));
        assert_eq!(
            parse(&formatted),
            Some(Delegation { instruction: "Check /tmp/upload".into(), framing: Some("Checking /tmp/upload.".into()) })
        );
    }

    #[test]
    fn includes_empty_transcript_delta_and_omits_generic_framing() {
        let formatted = format_handoff(&Handoff {
            instruction: "and open a PR",
            transcript_delta: &[],
            voice: Some("On it."),
            context: Some("  "),
            header: Header::Continued,
            call_log_attached: false,
        });
        assert_eq!(formatted, CONTINUED_DELEGATION);
        assert!(!formatted.contains("\"voice\""));
        assert!(!formatted.contains("\"context\""));
        assert_eq!(parse(&formatted), Some(Delegation { instruction: "and open a PR".into(), framing: None }));
    }

    #[test]
    fn handoff_header_continues_lapses_and_resets_after_compaction() {
        let start = Instant::now();
        let mut handoffs = Handoffs::default();
        assert_eq!(handoffs.header("ses_a", None, start), Header::Full);
        assert_eq!(handoffs.header("ses_a", None, start + Duration::from_secs(29 * 60)), Header::Continued);
        assert_eq!(handoffs.header("ses_a", None, start + HEADER_LAPSE), Header::Continued);
        assert_eq!(handoffs.header("ses_a", None, start + 2 * HEADER_LAPSE + Duration::from_secs(1)), Header::Full);
        assert_eq!(handoffs.header("ses_a", None, start + 2 * HEADER_LAPSE + Duration::from_secs(2)), Header::Continued);
        assert_eq!(handoffs.header("ses_b", None, start), Header::Full);
        assert_eq!(handoffs.header("ses_b", None, start + Duration::from_secs(1)), Header::Continued);

        let mut handoffs = Handoffs::default();
        assert_eq!(handoffs.header("ses_c", None, start), Header::Full);
        assert_eq!(handoffs.header("ses_c", Some("cmp_1"), start + Duration::from_secs(1)), Header::Full);
        assert_eq!(handoffs.header("ses_c", Some("cmp_1"), start + Duration::from_secs(2)), Header::Continued);
        assert_eq!(handoffs.header("ses_c", Some("cmp_2"), start + Duration::from_secs(3)), Header::Full);
        assert_eq!(handoffs.header("ses_c", Some("cmp_2"), start + HEADER_LAPSE + Duration::from_secs(3)), Header::Continued);
        assert_eq!(handoffs.header("ses_c", Some("cmp_2"), start + 2 * HEADER_LAPSE + Duration::from_secs(4)), Header::Full);
    }

    #[test]
    fn framing_keeps_acknowledgements_that_name_the_task() {
        for ack in [
            "Checking the upload test.", "Running unit tests.", "Checking the README.", "Renaming fetchUser.",
            "Checking the session drawer.", "Check why the upload test fails on staging",
        ] {
            assert_eq!(framing(ack), Some(ack), "{ack}");
        }
    }

    #[test]
    fn framing_drops_generic_acknowledgements() {
        for ack in [
            "On it.", "Sure, I'll take a look.", "Alright, I'll get on it.", "Okay, I'll look into it.",
            "Okay, I'll get right on it.", "I'll take a look.", "Sure, I'll see what's there.", "Checking that now.",
            "Looking that up now.", "Working on that.", "Sure", "  ", "", "Let me look into that.", "Checking.",
            "I'm checking on that.", "Let me dig into that.", "Checking your sessions.", "Checking with the team.",
            "Sending that to the session.", "Yeah, I heard you.", "Yeah, good call.", "Still digging into that.",
            "Yeah.", "Makes sense, noted.", "Sure, I’ll take a look.",
        ] {
            assert_eq!(framing(ack), None, "{ack}");
        }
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
            "Voice delegation. Header\n{\"instruction\": \"test\", \"context\": 1}",
        ] {
            assert_eq!(parse(text), None, "{text}");
            assert!(!is_delegation(text));
        }
    }
}
