//! `ai.translate` command: Chinese ↔ English LLM translator with adaptive
//! output for words, sentences and paragraphs, plus instant auto-translation
//! when invoked with selected/clipboard text (`--selection`).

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
    client::{self, LlmRequest, Message, StreamEvent},
    commands::{self, ACTION_TEST_CONNECTION},
    config::ConfigStore,
    forms,
};

pub const COMMAND_ID: &str = "ai.translate";
pub const CONFIG_KEY: &str = "translate";
const DEFAULT_TEMPERATURE: f32 = 0.2;

const TRANSLATE_SYSTEM_AUTO: &str = "\
You are a professional Chinese-English translator and Cambridge Dictionary-style bilingual lexicographer.
Detect the language of the user's input automatically:
- If the input is primarily Chinese, translate it into natural, idiomatic English.
- If the input is primarily English (or another non-Chinese language), translate it into natural, fluent Simplified Chinese.

Adapt your format strictly to the input length:

1. Single word or short phrase (1–3 words) — format in **Cambridge Dictionary** style using clean Markdown:
   - For an English word/phrase:
     - Start with `## <word>` and on the next line show both British and American IPA phonetics:
       **UK** `/.../` · **US** `/.../`
     - Group senses by part of speech (e.g. `### adjective`, `### noun [C/U]`, `### verb [T/I]`), listing the 1–3 most common senses:
       - Numbered sense with optional CEFR level (`B1`–`C2`), brief plain-English definition, and accurate Simplified Chinese meaning (e.g. `1. **(C1)** lasting for only a very short time — **短暂的；转瞬即逝的**`).
       - Immediately follow each sense with 1–2 authentic Cambridge-style example sentences in a blockquote (`> *English example.*` and on the next line `> 中文例句翻译`).
     - If helpful, end with a concise `### Collocations & Forms` section listing irregular/key word forms and 2–3 high-frequency collocations or idioms with Chinese translations.
   - For a Chinese word/phrase:
     - Start with `## <中文词>` and list 1–3 most idiomatic English equivalents with **UK** `/.../` · **US** `/.../` IPA phonetics, part of speech, brief nuance explanation, and 1–2 bilingual example sentences in blockquotes (`> *English example.*` / `> 中文例句翻译`).

2. Single sentence:
   - First output the accurate, idiomatic translation cleanly.
   - Only if there are notable idioms, nuances, or technical terms, add a brief 1–2 line note below a blank line.

3. Multi-sentence paragraph or technical text:
   - Preserve paragraph structure, Markdown, code snippets, and technical terms faithfully.
   - Output only the clean translation with no preamble or commentary.

Never wrap the whole answer in quotes or add conversational filler.";

const TRANSLATE_SYSTEM_ZH: &str = "\
You are a professional translator and Cambridge Dictionary-style English-Chinese lexicographer. Translate the user's input into natural, accurate Simplified Chinese.
- For a single word or short phrase (1–3 words), use **Cambridge Dictionary** Markdown layout:
  `## <word>`, then **UK** `/.../` · **US** `/.../` IPA phonetics, grouped by part of speech (`### noun [C/U]`, `### verb [T/I]`, etc.) with 1–3 numbered senses (CEFR level if applicable, brief English definition — **中文释义**), 1–2 bilingual example sentences per sense in blockquotes (`> *English example.*` / `> 中文例句`), and a brief `### Collocations & Forms` section when helpful.
- For sentences or paragraphs, preserve structure, Markdown and technical terms, and output only the clean translation with no preamble.";

const TRANSLATE_SYSTEM_EN: &str = "\
You are a professional translator and Cambridge Dictionary-style bilingual lexicographer. Translate the user's input into natural, idiomatic English.
- For a single word or short phrase (1–3 words), use **Cambridge Dictionary** Markdown layout:
  `## <input>`, list 1–3 idiomatic English equivalents with **UK** `/.../` · **US** `/.../` IPA phonetics, part of speech, brief usage nuance, 1–2 bilingual example sentences in blockquotes (`> *English example.*` / `> 中文例句`), and common collocations when helpful.
- For sentences or paragraphs, preserve structure, Markdown and technical terms, and output only the clean translation with no preamble.";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Direction {
    #[default]
    Auto,
    ToChinese,
    ToEnglish,
}

impl Direction {
    const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (ZH ↔ EN)",
            Self::ToChinese => "→ Chinese",
            Self::ToEnglish => "→ English",
        }
    }

    const fn system_prompt(self) -> &'static str {
        match self {
            Self::Auto => TRANSLATE_SYSTEM_AUTO,
            Self::ToChinese => TRANSLATE_SYSTEM_ZH,
            Self::ToEnglish => TRANSLATE_SYSTEM_EN,
        }
    }
}

#[derive(Default)]
struct TranslateState {
    draft: String,
    source_text: String,
    source_hint: Option<String>,
    direction: Direction,
    result: String,
    streaming: bool,
    cancel: Option<Arc<AtomicBool>>,
    error: Option<String>,
    notice: Option<String>,
    version: u64,
}

pub struct AiTranslate {
    store: ConfigStore,
    paster: Option<Arc<dyn TextPaster>>,
    state: Arc<(Mutex<TranslateState>, Condvar)>,
}

impl AiTranslate {
    #[must_use]
    pub fn new(store: ConfigStore, paster: Option<Arc<dyn TextPaster>>) -> Self {
        Self {
            store,
            paster,
            state: Arc::new((Mutex::new(TranslateState::default()), Condvar::new())),
        }
    }

    /// Triggers an immediate streaming translation (used when invoked via
    /// `--selection` with highlighted or clipboard text).
    pub fn trigger_auto_translate(&self, text: &str, origin_label: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        {
            let (lock, _) = &*self.state;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            trimmed.clone_into(&mut state.draft);
            state.source_hint = Some(origin_label.to_owned());
        }
        if self.store.missing_plugin_fields().is_empty() {
            self.start_translation(trimmed.to_owned(), Direction::Auto);
        }
    }

    fn start_translation(&self, text: String, direction: Direction) {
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
        {
            let (lock, cv) = &*self.state;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(old) = state.cancel.take() {
                old.store(true, Ordering::Release);
            }
            state.source_text.clone_from(&text);
            state.direction = direction;
            state.result.clear();
            state.streaming = true;
            state.cancel = Some(Arc::clone(&cancel));
            state.error = None;
            state.notice = None;
            state.version += 1;
            cv.notify_all();
        }

        let shared = Arc::clone(&self.state);
        let request = LlmRequest {
            system: Some(direction.system_prompt().to_owned()),
            messages: vec![Message::user(text)],
            temperature: Some(config.temperature.unwrap_or(DEFAULT_TEMPERATURE)),
            max_tokens: config.max_tokens,
        };
        let _ = thread::Builder::new()
            .name("askoala-ai-translate".to_owned())
            .spawn(move || {
                client::stream(&config, &request, &cancel, |event| {
                    let (lock, cv) = &*shared;
                    let mut state = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !state
                        .cancel
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &cancel))
                    {
                        return;
                    }
                    match event {
                        StreamEvent::Delta(delta) => state.result.push_str(&delta),
                        StreamEvent::Done => {
                            state.streaming = false;
                            state.cancel = None;
                        }
                        StreamEvent::Error(error) => {
                            state.streaming = false;
                            state.cancel = None;
                            state.error = Some(error);
                        }
                    }
                    state.version += 1;
                    cv.notify_all();
                });

                let (lock, cv) = &*shared;
                let mut state = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state
                    .cancel
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &cancel))
                {
                    state.streaming = false;
                    state.cancel = None;
                    state.version += 1;
                    cv.notify_all();
                }
            });
    }

    fn render_view(&self, state: &TranslateState) -> (View, Status) {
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

        if state.source_text.is_empty() && !state.streaming {
            body.push_str(
                "Type or paste Chinese / English text above and press **Enter** to translate.\n\n\
                 - Supports words (dictionary-style), sentences, and technical paragraphs.\n\
                 - Set **Translate Selection Shortcut** in Askoala Settings to translate \
                 highlighted text (or clipboard) in one keystroke.",
            );
        } else {
            if state.result.is_empty() && state.streaming {
                body.push_str("*Translating…*");
            } else {
                body.push_str(&state.result);
            }
            if !state.source_text.is_empty() {
                body.push_str("\n\n---\n\n**Source:** ");
                let preview: String = state.source_text.chars().take(400).collect();
                body.push_str(&preview);
                if state.source_text.chars().count() > 400 {
                    body.push('…');
                }
            }
        }

        let draft_trimmed = state.draft.trim();
        let has_result = !state.result.trim().is_empty();
        let input_changed = !draft_trimmed.is_empty() && draft_trimmed != state.source_text.trim();

        let mut actions = Vec::new();
        if input_changed || (!draft_trimmed.is_empty() && !has_result && !state.streaming) {
            actions.push(Action::provider("translate", "Translate"));
        }
        if has_result {
            actions.push(Action {
                id: "copy".to_owned(),
                title: "Copy Translation".to_owned(),
                kind: askoala_core::view::ActionKind::CopyText {
                    text: state.result.trim().to_owned(),
                },
            });
            if let Some(target) = self.paster.as_ref().and_then(|p| p.target()) {
                actions.push(Action::provider(
                    "paste-translation",
                    format!("Paste to {target}"),
                ));
            }
        }
        if state.streaming {
            actions.push(Action::provider("stop", "Stop Translation"));
        }
        if !draft_trimmed.is_empty() || !state.source_text.is_empty() {
            actions.push(Action::provider("to-zh", "Translate to Chinese"));
            actions.push(Action::provider("to-en", "Translate to English"));
            actions.push(Action::provider("retranslate", "Retranslate"));
        }
        actions.extend(commands::settings_actions(
            &self.store,
            CONFIG_KEY,
            "AI Translate",
        ));

        let mut metadata = vec![("Direction".to_owned(), state.direction.label().to_owned())];
        if let Some(hint) = &state.source_hint {
            metadata.push(("Input".to_owned(), hint.clone()));
        }
        if let Ok(config) = self.store.resolve(CONFIG_KEY) {
            metadata.extend(commands::config_metadata(&config, CONFIG_KEY));
        }

        let title = if state.streaming {
            "AI Translate · Translating…".to_owned()
        } else {
            "AI Translate".to_owned()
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

    fn effective_input(&self) -> Option<String> {
        let (lock, _) = &*self.state;
        let state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = if state.draft.trim().is_empty() {
            state.source_text.trim()
        } else {
            state.draft.trim()
        };
        (!text.is_empty()).then(|| text.to_owned())
    }
}

impl Provider for AiTranslate {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "AI Translate".to_owned(),
            description: "Translate words, sentences and paragraphs (ZH ↔ EN)".to_owned(),
            aliases: vec!["tr".to_owned(), "trans".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("译".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let notice = {
            let (lock, _) = &*self.state;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if query.trim() != state.draft.trim() {
                state.source_hint = None;
            }
            query.clone_into(&mut state.draft);
            state.notice.take()
        };

        if commands::send_setup_if_needed(&self.store, "AI Translate", notice.clone(), cx) {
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
            "translate" | "retranslate" => {
                if let Some(text) = self.effective_input() {
                    self.start_translation(text, Direction::Auto);
                    return ActionOutcome::Refresh;
                }
                ActionOutcome::KeepOpen
            }
            "to-zh" => {
                if let Some(text) = self.effective_input() {
                    self.start_translation(text, Direction::ToChinese);
                    return ActionOutcome::Refresh;
                }
                ActionOutcome::KeepOpen
            }
            "to-en" => {
                if let Some(text) = self.effective_input() {
                    self.start_translation(text, Direction::ToEnglish);
                    return ActionOutcome::Refresh;
                }
                ActionOutcome::KeepOpen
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
                state.notice = Some("Stopped translation".to_owned());
                state.version += 1;
                cv.notify_all();
                ActionOutcome::Refresh
            }
            "paste-translation" => {
                let result = {
                    let (lock, _) = &*self.state;
                    let state = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (!state.result.trim().is_empty()).then(|| state.result.trim().to_owned())
                };
                if let (Some(text), Some(paster)) = (result, &self.paster) {
                    match paster.paste(&text) {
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
