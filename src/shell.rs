use std::collections::HashSet;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use opencode_feature_composer_input::suggestions;
use opencode_kit::async_task::block_on_fast;
use opencode_kit::client::{Prompt, Server};
use opencode_kit::model::{Delivery, Message, Transcript};
use opencode_kit::wire_error::{WireError, WireKind};
use opencode_ui::prompt_history::Entry;
use rune::{TextEdit, Tx};
use serde_json::Value;

use crate::app::App;

const PREFIX: char = '!';

#[derive(Default)]
pub struct State {
    jobs: Vec<Job>,
    unfolded: HashSet<String>,
    scanned: Option<(String, u64)>,
}

impl State {
    pub fn refold(&mut self) {
        self.unfolded.clear();
        self.scanned = None;
    }
}

struct Job {
    session: String,
    message: String,
    creates: bool,
    rx: Receiver<Result<(), WireError>>,
}

struct Run {
    session: String,
    message: String,
    command: String,
    choice: Prompt,
    create_in: Option<String>,
}

pub fn command(text: &str) -> Option<&str> {
    text.strip_prefix(PREFIX).map(str::trim)
}

impl App {
    pub fn shell_mode(&self) -> bool {
        self.edit.text.starts_with(PREFIX)
    }

    pub fn shell_running(&self, session: &str) -> bool {
        self.shell.jobs.iter().any(|job| job.session == session)
    }

    pub fn shell_starting(&self, session: &str) -> bool {
        self.shell.jobs.iter().any(|job| job.creates && job.session == session) && self.session(session).is_none()
    }

    pub fn run_shell(&mut self, command: &str, message: String, choice: Prompt, tx: &mut Tx) {
        if command.is_empty() {
            return;
        }
        let Some(server) = self.server() else {
            self.warn("Shell commands need a live opencode server", "");
            return;
        };
        self.history.add(Entry::of(&self.edit), false);
        self.drafts.remove(&self.draft_key());
        let (session, create_in) = match self.active.clone() {
            Some(session) => {
                if self.is_archived(&session) {
                    self.restore_session(&session, tx);
                }
                (session, None)
            }
            None => {
                let session = opencode_kit::client::session_id();
                self.transcripts.insert(session.clone(), Transcript::new(session.clone(), Vec::new()));
                self.note_transcript_changed(&session);
                self.active = Some(session.clone());
                (session, Some(self.directory.clone()))
            }
        };
        let creates = create_in.is_some();
        let run = Run { session: session.clone(), message: message.clone(), command: command.to_owned(), choice, create_in };
        let (done, rx) = channel();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let _ = done.send(block_on_fast(execute(&server, &run)));
            if let Some(waker) = waker {
                waker();
            }
        });
        self.shell.jobs.push(Job { session: session.clone(), message, creates, rx });
        let focused = self.edit.focused;
        self.edit = TextEdit::new("");
        self.edit.focused = focused;
        suggestions::suggest_drop(self);
        session_view::jump::return_to_end(self, &session);
        tx.scroll_to_y(format!("scroll-{session}"), f32::MAX);
        tx.instant();
    }

    fn unfold_shells(&mut self) -> bool {
        let Some(session) = self.active.clone() else { return false };
        let rev = self.transcript_rev(&session);
        let at = (session, rev);
        if self.shell.scanned.as_ref() == Some(&at) {
            return false;
        }
        let Some(t) = self.transcripts.get(&at.0) else { return false };
        let ids: Vec<String> = t
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::Note { id, .. } if !self.shell.unfolded.contains(id) => Some(id.clone()),
                _ => None,
            })
            .collect();
        self.shell.scanned = Some(at);
        for id in &ids {
            self.view.expanded.insert(format!("c-{id}"));
            self.view.expanded.insert(format!("tool:{id}"));
        }
        let changed = !ids.is_empty();
        self.shell.unfolded.extend(ids);
        changed
    }

    pub fn stop_shell(&mut self, session: &str) {
        let Some(server) = self.server() else { return };
        let messages: Vec<String> = self.shell.jobs.iter().filter(|job| job.session == session).map(|job| job.message.clone()).collect();
        let directory = self.active_directory();
        let session = session.to_owned();
        let _ = opencode_kit::async_task::spawn_async("cubby-shell-stop", async move {
            for message in messages {
                if let Err(e) = kill(&server, &session, &message, &directory).await {
                    eprintln!("cubby: couldn't stop the shell command: {e:?}");
                }
            }
        });
    }
}

async fn execute(server: &Server, run: &Run) -> Result<(), WireError> {
    let (agent, model) = (run.choice.agent.as_deref(), run.choice.model.as_ref());
    if let Some(directory) = &run.create_in {
        server.create_session_as(&run.session, directory, agent, model).await?;
    } else {
        if let Some(agent) = agent {
            server.switch_agent(&run.session, agent).await?;
        }
        if let Some(model) = model {
            server.switch_model(&run.session, model).await?;
        }
    }
    server.shell(&run.session, Some(&run.message), &run.command).await?;
    wake(server, &run.session, &run.message).await
}

async fn shell_id(server: &Server, session: &str, message: &str) -> Result<Option<String>, WireError> {
    let reply = server.get(&format!("/api/session/{session}/message/{message}")).await?;
    Ok(reply["data"]["shellID"].as_str().map(str::to_owned))
}

fn waiting_output(inbox: &Value, shell: &str) -> Option<String> {
    let item = inbox["data"].as_array()?.iter().find(|item| {
        let metadata = &item["payload"]["metadata"];
        metadata["shellID"] == shell && metadata["state"] == "completed"
    })?;
    item["id"].as_str().map(str::to_owned)
}

async fn wake(server: &Server, session: &str, message: &str) -> Result<(), WireError> {
    let Some(shell) = shell_id(server, session, message).await? else { return Ok(()) };
    let inbox = server.get(&format!("/api/session/{session}/inbox")).await?;
    let Some(item) = waiting_output(&inbox, &shell) else { return Ok(()) };
    for delivery in [Delivery::Queue, Delivery::Steer] {
        match server.set_delivery(session, &item, delivery).await {
            Err(e) if matches!(e.kind, WireKind::Status { status: 409, .. }) => return Ok(()),
            result => result?,
        }
    }
    Ok(())
}

async fn kill(server: &Server, session: &str, message: &str, directory: &str) -> Result<(), WireError> {
    let Some(shell) = shell_id(server, session, message).await? else { return Ok(()) };
    let directory = opencode_search::query::percent_encode(directory);
    server.write("DELETE", &format!("/api/shell/{shell}?location%5Bdirectory%5D={directory}"), None).await.map(|_| ())
}

pub fn poll(s: &mut App) -> bool {
    let mut errors = Vec::new();
    let before = s.shell.jobs.len();
    s.shell.jobs.retain(|job| match job.rx.try_recv() {
        Err(TryRecvError::Empty) => true,
        Ok(Err(e)) => {
            errors.push(e);
            false
        }
        Ok(Ok(())) | Err(TryRecvError::Disconnected) => false,
    });
    for e in &errors {
        s.send_failed(e);
    }
    let unfolded = s.unfold_shells();
    unfolded || s.shell.jobs.len() != before
}

#[cfg(test)]
mod tests;
