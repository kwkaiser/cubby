use opencode_kit::model::{Message, NoticeKind};

pub fn hidden(message: &Message) -> bool {
    matches!(
        message,
        Message::Notice(n)
            if matches!(n.kind, NoticeKind::Agent { .. } | NoticeKind::Model { .. } | NoticeKind::Moved { .. })
    )
}

pub fn hidden_event(ty: &str) -> bool {
    matches!(ty, "session.agent.selected" | "session.model.selected" | "session.moved")
}
