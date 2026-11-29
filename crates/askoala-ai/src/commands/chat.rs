//! `ai.chat` command: multi-turn streaming AI chat with persistent in-memory
//! conversation state across window toggles.

use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, FormOutcome, Provider, QueryContext},
    view::{Action, Detail, DetailView, FormValues, Icon, Status, View},
};

use crate::{
    TextPaster,
    client::{self, LlmRequest, Message, Role, StreamEvent},
    commands::{self, ACTION_TEST_CONNECTION},
    config::ConfigStore,
    forms,
};

pub const COMMAND_ID: &str = "ai.chat";
pub const CONFIG_KEY: &str = "chat";
const MAX_HISTORY_MESSAGES: usize = 20;
const CHAT_SYSTEM_PROMPT: &str = "You are a helpful, concise assistant inside a desktop launcher. \
Use clear Markdown formatting when helpful (headings, bullet lists, and fenced code blocks). \
Respond in the same language as the user.";

#[derive(Default)]
struct ChatState {
    /// Latest text in the input box (for Enter → Send).
    draft: String,
    messages: Vec<Message>,
    streaming: bool,
    cancel: Option<Arc<AtomicBool>>,
    error: Option<String>,
    notice: Option<String>,
    version: u64,
}

pub struct AiChat {
    store: ConfigStore,
    paster: Option<Arc<dyn TextPaster>>,
    state: Arc<(Mutex<ChatState>, Condvar)>,
}

fn apply_chat_event(
    shared: &(Mutex<ChatState>, Condvar),
    cancel: &Arc<AtomicBool>,
    event: StreamEvent,
) {
    let (lock, cv) = shared;
    let mut state = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state
        .cancel
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, cancel))
    {
        return;
    }
    match event {
        StreamEvent::Delta(delta) => {
            if let Some(last) = state.messages.last_mut()
                && last.role == Role::Assistant
            {
                last.content.push_str(&delta);
            }
        }
        StreamEvent::Done => {
            state.streaming = false;
            state.cancel = None;
        }
        StreamEvent::Error(error) => {
            state.streaming = false;
            state.cancel = None;
            state.error = Some(error);
            if state
                .messages
                .last()
                .is_some_and(|m| m.role == Role::Assistant && m.content.is_empty())
            {
                state.messages.pop();
            }
        }
    }
    state.version += 1;
    cv.notify_all();
}

fn finish_chat_stream(shared: &(Mutex<ChatState>, Condvar), cancel: &Arc<AtomicBool>) {
    let (lock, cv) = shared;
    let mut state = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state
        .cancel
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, cancel))
    {
        state.streaming = false;
        state.cancel = None;
        state.version += 1;
        cv.notify_all();
    }
}

impl AiChat {
    #[must_use]
    pub fn new(store: ConfigStore, paster: Option<Arc<dyn TextPaster>>) -> Self {
        Self {
            store,
            paster,
            state: Arc::new((Mutex::new(ChatState::default()), Condvar::new())),
        }
    }

    fn start_stream(&self, prompt: Option<String>) {
        let config = match self.store.resolve(CONFIG_KEY) {
            Ok(config) => config,
            Err(error) => {
                let (lock, cv) = &*self.state;
                let mut state = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.error = Some(error);
                state.version += 1;
                cv.notify_all();
                return;
            }
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let Some(request_messages) = self.prepare_stream_state(prompt, &cancel) else {
            return;
        };

        let shared = Arc::clone(&self.state);
        let request = LlmRequest {
            system: Some(CHAT_SYSTEM_PROMPT.to_owned()),
            messages: request_messages,
            temperature: config.temperature,
            max_tokens: config.max_tokens,
        };
        let _ = thread::Builder::new()
            .name("askoala-ai-chat".to_owned())
            .spawn(move || {
                client::stream(&config, &request, &cancel, |event| {
                    apply_chat_event(&shared, &cancel, event);
                });
                finish_chat_stream(&shared, &cancel);
            });
    }

    fn prepare_stream_state(
        &self,
        prompt: Option<String>,
        cancel: &Arc<AtomicBool>,
    ) -> Option<Vec<Message>> {
        let (lock, cv) = &*self.state;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(old) = state.cancel.take() {
            old.store(true, Ordering::Release);
        }
        if let Some(text) = prompt {
            state.messages.push(Message::user(text));
        } else if matches!(state.messages.last().map(|m| m.role), Some(Role::Assistant)) {
            state.messages.pop();
        }
        if state.messages.is_empty() {
            return None;
        }
        if state.messages.len() > MAX_HISTORY_MESSAGES {
            let drop_count = state.messages.len() - MAX_HISTORY_MESSAGES;
            state.messages.drain(..drop_count);
        }
        let history = state.messages.clone();
        state.messages.push(Message::assistant(String::new()));
        state.streaming = true;
        state.cancel = Some(Arc::clone(cancel));
        state.error = None;
        state.notice = None;
        state.version += 1;
        cv.notify_all();
        Some(history)
    }

    fn render_view(&self, state: &ChatState) -> (View, Status) {
        let mut body = String::new();
        if let Some(notice) = &state.notice {
            body.push_str("> ");
            body.push_str(notice);
            body.push_str("\n\n");
        }
        if let Some(error) = &state.error {
            body.push_str("> **Error:** ");
            body.push_str(error);
            body.push_str("\n\n");
        }
        if state.messages.is_empty() {
            body.push_str(
                "Type a question above and press **Enter** to start chatting.\n\n\
                 - Follow-up questions keep the conversation context.\n\
                 - Press **Ctrl+K** for New Chat, Copy, Regenerate, or Model Settings.",
            );
        } else {
            for (idx, msg) in state.messages.iter().enumerate() {
                if idx > 0 {
                    body.push_str("\n\n---\n\n");
                }
                match msg.role {
                    Role::User => {
                        body.push_str("### You\n");
                        body.push_str(&msg.content);
                    }
                    Role::Assistant => {
                        body.push_str("### Assistant\n");
                        if msg.content.is_empty() && state.streaming {
                            body.push_str("*Thinking…*");
                        } else {
                            body.push_str(&msg.content);
                        }
                    }
                }
            }
        }

        let last_reply = state
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant && !m.content.is_empty())
            .map(|m| m.content.clone());

        let mut actions = Vec::new();
        if !state.draft.trim().is_empty() {
            actions.push(Action::provider("send", "Send Message"));
        }
        if let Some(reply) = &last_reply {
            actions.push(Action::copy(reply.clone()));
            if let Some(target) = self.paster.as_ref().and_then(|p| p.target()) {
                actions.push(Action::provider(
                    "paste-reply",
                    format!("Paste to {target}"),
                ));
            }
        }
        if state.streaming {
            actions.push(Action::provider("stop", "Stop Generation"));
        }
        if !state.messages.is_empty() {
            actions.push(Action::provider("regenerate", "Regenerate"));
            actions.push(Action::provider("new-chat", "New Chat"));
            actions.push(Action::copy(format_conversation(&state.messages)));
        }
        actions.extend(commands::settings_actions(
            &self.store,
            CONFIG_KEY,
            "AI Chat",
        ));

        let mut metadata = match self.store.resolve(CONFIG_KEY) {
            Ok(config) => commands::config_metadata(&config, CONFIG_KEY),
            Err(_) => Vec::new(),
        };
        if !state.messages.is_empty() {
            metadata.push(("Messages".to_owned(), state.messages.len().to_string()));
        }

        let title = if state.streaming {
            "AI Chat · Generating…".to_owned()
        } else {
            "AI Chat".to_owned()
        };
        let status = if state.streaming {
            Status::Loading
        } else {
            Status::Ready
        };
        (
            View::Detail(DetailView {
                title,
                detail: Detail {
                    body,
                    image: None,
                    metadata,
                },
                actions,
            }),
            status,
        )
    }
}

fn format_conversation(messages: &[Message]) -> String {
    messages
        .iter()
        .map(|msg| {
            let label = match msg.role {
                Role::User => "You",
                Role::Assistant => "Assistant",
            };
            format!("{label}:\n{}", msg.content)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl Provider for AiChat {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "AI Chat".to_owned(),
            description: "Ask anything with streaming AI responses".to_owned(),
            aliases: vec!["ai".to_owned(), "chat".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("✦".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let notice = {
            let (lock, _) = &*self.state;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            query.clone_into(&mut state.draft);
            state.notice.take()
        };

        if commands::send_setup_if_needed(&self.store, "AI Chat", notice.clone(), cx) {
            return;
        }
        if let Some(notice) = notice {
            let (lock, _) = &*self.state;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.notice = Some(notice);
        }

        let (lock, cv) = &*self.state;
        let mut last_version;
        {
            let state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            last_version = state.version;
            let (view, status) = self.render_view(&state);
            if !cx.send(Some(view), status) {
                return;
            }
            if !state.streaming {
                return;
            }
        }

        loop {
            if cx.is_cancelled() {
                return;
            }
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while guard.version == last_version && guard.streaming && !cx.is_cancelled() {
                let (next_guard, _) = cv
                    .wait_timeout(guard, Duration::from_millis(60))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next_guard;
            }
            if cx.is_cancelled() {
                return;
            }
            if guard.version != last_version || !guard.streaming {
                last_version = guard.version;
                let (view, status) = self.render_view(&guard);
                let still_streaming = guard.streaming;
                drop(guard);
                if !cx.send(Some(view), status) || !still_streaming {
                    return;
                }
            }
        }
    }

    fn invoke(&self, _item_id: &str, action_id: &str) -> ActionOutcome {
        match action_id {
            "send" => {
                let prompt = {
                    let (lock, _) = &*self.state;
                    let state = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let trimmed = state.draft.trim();
                    if trimmed.is_empty() {
                        return ActionOutcome::KeepOpen;
                    }
                    trimmed.to_owned()
                };
                self.start_stream(Some(prompt));
                ActionOutcome::ClearArguments
            }
            "stop" => {
                let (lock, cv) = &*self.state;
                let mut state = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(cancel) = state.cancel.take() {
                    cancel.store(true, Ordering::Release);
                }
                state.streaming = false;
                state.notice = Some("Stopped generation".to_owned());
                state.version += 1;
                cv.notify_all();
                ActionOutcome::Refresh
            }
            "regenerate" => {
                self.start_stream(None);
                ActionOutcome::Refresh
            }
            "new-chat" => {
                let (lock, cv) = &*self.state;
                let mut state = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(cancel) = state.cancel.take() {
                    cancel.store(true, Ordering::Release);
                }
                state.messages.clear();
                state.streaming = false;
                state.error = None;
                state.notice = Some("Started a new conversation".to_owned());
                state.version += 1;
                cv.notify_all();
                ActionOutcome::ClearArguments
            }
            "paste-reply" => {
                let reply = {
                    let (lock, _) = &*self.state;
                    let state = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.role == Role::Assistant && !m.content.is_empty())
                        .map(|m| m.content.clone())
                };
                if let (Some(reply), Some(paster)) = (reply, &self.paster) {
                    match paster.paste(&reply) {
                        Ok(_) => return ActionOutcome::CloseWindow,
                        Err(error) => {
                            let (lock, _) = &*self.state;
                            let mut state = lock
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            state.error = Some(format!("Paste failed: {error}"));
                            return ActionOutcome::Refresh;
                        }
                    }
                }
                ActionOutcome::KeepOpen
            }
            ACTION_TEST_CONNECTION => {
                let result = self
                    .store
                    .resolve(CONFIG_KEY)
                    .and_then(|cfg| client::test_connection(&cfg).map(|reply| (cfg.model, reply)));
                let (lock, _) = &*self.state;
                let mut state = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match result {
                    Ok((model, reply)) => {
                        state.error = None;
                        state.notice = Some(format!("Connected to {model}: {reply}"));
                    }
                    Err(error) => state.error = Some(format!("Connection test failed: {error}")),
                }
                ActionOutcome::Refresh
            }
            _ => ActionOutcome::KeepOpen,
        }
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        if let Some(outcome) = forms::submit_settings_form(&self.store, form_id, values) {
            if outcome.errors.is_empty() {
                let (lock, _) = &*self.state;
                let mut state = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.error = None;
                state.notice = Some("Saved AI settings".to_owned());
            }
            return outcome;
        }
        FormOutcome::error("", "Unknown form")
    }
}
