use opencode_kit::client::Request;
use opencode_kit::model::{Message, NoticeKind, Part, SessionInfo, SharedStr, intern_agent_opt, intern_directory, intern_parent};

use super::App;

fn spawned(parts: &[Part], child: &str) -> bool {
    parts.iter().any(|p| {
        matches!(p, Part::Tool(tool)
            if matches!(tool.name.as_str(), "task" | "subagent")
                && tool.payload.summary().meta_session_id() == Some(child))
    })
}

impl App {
    pub(super) fn is_known_child(&self, parent: &str, child: &str) -> bool {
        if self.subagent_children(parent).iter().any(|i| &*i.id == child) {
            return true;
        }
        if self.session(child).is_some_and(|i| i.parent.as_deref() == Some(parent)) {
            return true;
        }
        let Some(transcript) = self.transcripts.get(parent) else { return false };
        transcript.messages.iter().any(|m| match m {
            Message::Assistant(a) => spawned(&a.parts, child),
            Message::Note { step, .. } => spawned(&step.parts, child),
            Message::Notice(n) => matches!(&n.kind, NoticeKind::Finished(f)
                if f.subagent && f.child.as_deref() == Some(child)),
            _ => false,
        })
    }

    pub(super) fn newest_child<'a>(&'a self, parent: &str, description: &str) -> Option<&'a str> {
        let matches = |i: &SessionInfo| description.is_empty() || i.title.starts_with(description);
        if let Some(info) = self
            .subagent_children(parent)
            .iter()
            .filter(|i| matches(i))
            .max_by_key(|i| i.created)
        {
            return Some(info.id.as_str());
        }
        if let Some(info) = self
            .sessions
            .iter()
            .chain(self.archive.sessions.iter())
            .filter(|i| i.parent.as_deref() == Some(parent) && matches(i))
            .max_by_key(|i| i.created)
        {
            return Some(info.id.as_str());
        }
        self.children
            .values()
            .flatten()
            .filter(|i| i.parent.as_deref() == Some(parent) && matches(i))
            .max_by_key(|i| i.created)
            .map(|i| i.id.as_str())
    }

    pub(super) fn ensure_child_session(&mut self, parent: &str, child: &str, title: &str, agent: &str) {
        if self.session(child).is_none() {
            let from = self.session(parent).cloned();
            let title = if !title.trim().is_empty() {
                title.trim().to_owned()
            } else if !agent.trim().is_empty() {
                agent.trim().to_owned()
            } else {
                "Subagent".to_owned()
            };
            let info = SessionInfo {
                id: SharedStr::new(child),
                parent: intern_parent(parent),
                project: from.as_ref().map(|i| i.project.clone()).unwrap_or_default(),
                title: title.into_boxed_str(),
                directory: from.as_ref().map(|i| i.directory.share()).unwrap_or_else(|| intern_directory(&self.directory)),
                agent: intern_agent_opt(agent),
                created: self.now_ms(),
                ..Default::default()
            };
            self.children.entry(parent.to_owned()).or_default().push(info);
            self.read(Request::Info(child.to_owned()));
        } else if !title.trim().is_empty() {
            let want: Box<str> = title.trim().into();
            if let Some(info) = self
                .sessions
                .iter_mut()
                .chain(self.archive.sessions.iter_mut())
                .chain(self.children.values_mut().flatten())
                .find(|i| &*i.id == child && i.title.trim().is_empty())
            {
                info.title = want;
            }
        }
    }
}
