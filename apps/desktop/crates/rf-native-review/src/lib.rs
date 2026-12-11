//! Pure review binding and input guards. AppKit lives in a separate audited crate.
#![forbid(unsafe_code)]
use rf_code_state::{CodexFields, CodexRequest};
use std::collections::VecDeque;

pub const ARM_MS: u64 = 600;
pub const OPEN_INTERVAL_MS: u64 = 1000;
pub const REOPEN_INTERVAL_MS: u64 = 2000;
pub const OPEN_ROLLING_MAX: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub generation: u64,
    pub handle: String,
    pub revision: u64,
    pub window: u64,
}
#[derive(Clone)]
pub enum Content {
    Consent { text: &'static str },
    Request(Box<CodexRequest>),
    Link { url: String, host: String },
    Delete { title: String },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Pointer,
    ExplicitAx,
    Keyboard,
    Unknown,
}
#[derive(Clone, Copy)]
pub struct Facts {
    pub app_active: bool,
    pub panel_key: bool,
    pub visible: bool,
    pub unobstructed_by_own_windows: bool,
    pub content_revision: u64,
    pub fresh_press: bool,
    pub released_prior_input: bool,
    pub repeat: bool,
    pub explicit_focus: bool,
    pub source: Source,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewError {
    Busy,
    RateLimited,
    Stale,
    NotArmed,
    InvalidChoice,
}
#[derive(Clone)]
pub enum Choice {
    Index { index: usize, fields: Option<CodexFields> },
    Continue,
    Dismiss,
    OpenLink,
    VisitRequestUrl,
    Delete,
}
pub struct Review {
    pub binding: Binding,
    pub content: Content,
    armed_at: Option<u64>,
    pub terminal: bool,
}
impl Review {
    pub fn armed_at(&self) -> Option<u64> {
        self.armed_at
    }
}
pub struct Presenter {
    current: Option<Review>,
    opens: VecDeque<u64>,
    last_open: Option<u64>,
    last_closed: Option<(String, u64)>,
    submitting: bool,
}
impl Default for Presenter {
    fn default() -> Self {
        Self::new()
    }
}
impl Presenter {
    pub fn new() -> Self {
        Self {
            current: None,
            opens: VecDeque::with_capacity(OPEN_ROLLING_MAX),
            last_open: None,
            last_closed: None,
            submitting: false,
        }
    }
    pub fn current(&self) -> Option<&Review> {
        self.current.as_ref()
    }
    pub fn open(&mut self, binding: Binding, content: Content, now: u64) -> Result<bool, ReviewError> {
        if let Some(current) = &self.current {
            return if current.binding == binding && !current.terminal { Ok(false) } else { Err(ReviewError::Busy) };
        }
        while self.opens.front().is_some_and(|t| now.saturating_sub(*t) >= 60_000) {
            self.opens.pop_front();
        }
        if self.last_closed.as_ref().is_some_and(|(_, t)| now.saturating_sub(*t) < OPEN_INTERVAL_MS)
            || self.opens.len() >= OPEN_ROLLING_MAX
            || self.last_open.is_some_and(|t| now.saturating_sub(t) < OPEN_INTERVAL_MS)
            || self
                .last_closed
                .as_ref()
                .is_some_and(|(h, t)| *h == binding.handle && now.saturating_sub(*t) < REOPEN_INTERVAL_MS)
        {
            return Err(ReviewError::RateLimited);
        }
        self.opens.push_back(now);
        self.last_open = Some(now);
        self.current = Some(Review { binding, content, armed_at: None, terminal: false });
        Ok(true)
    }
    /// OS observations only: no web command accepts Facts or a native Choice.
    pub fn observe(&mut self, f: Facts, now: u64) {
        let Some(review) = &mut self.current else { return };
        if review.terminal
            || !f.app_active
            || !f.panel_key
            || !f.visible
            || !f.unobstructed_by_own_windows
            || f.content_revision != review.binding.revision
        {
            review.armed_at = None;
            return;
        }
        if review.armed_at.is_none() && f.released_prior_input {
            review.armed_at = now.checked_add(ARM_MS);
        }
    }
    /// Changing the actual owner preserves the request but requires a new full arming interval.
    pub fn owner_replaced(&mut self) {
        if let Some(review) = self.current.as_mut() {
            review.armed_at = None;
        }
    }
    pub fn choose(&mut self, binding: &Binding, choice: Choice, f: Facts, now: u64) -> Result<Choice, ReviewError> {
        if self.submitting {
            return Err(ReviewError::Stale);
        }
        self.observe(f, now);
        let review = self.current.as_mut().ok_or(ReviewError::Stale)?;
        if review.binding != *binding || review.terminal {
            return Err(ReviewError::Stale);
        }
        if !matches!(choice, Choice::Dismiss) {
            if review.armed_at.is_none_or(|t| now < t) || !f.fresh_press || !f.released_prior_input || f.repeat {
                return Err(ReviewError::NotArmed);
            }
            if !matches!(f.source, Source::Pointer | Source::ExplicitAx)
                || (f.source == Source::ExplicitAx && !f.explicit_focus)
            {
                return Err(ReviewError::NotArmed);
            }
            match (&review.content, &choice) {
                (Content::Consent { .. }, Choice::Continue)
                | (Content::Link { .. }, Choice::OpenLink)
                | (Content::Delete { .. }, Choice::Delete) => {}
                (Content::Request(request), Choice::VisitRequestUrl) => {
                    if !matches!(&request.ask,rf_code_state::CodexAsk::Mcp(m) if matches!(m.mode,rf_code_state::McpMode::Url{..}))
                    {
                        return Err(ReviewError::InvalidChoice);
                    }
                }
                (Content::Request(request), Choice::Index { index, fields }) => {
                    if !request.known_thread
                        || (*index >= request.choices.len()
                            && !(request.form && request.choices.is_empty() && *index == 0))
                    {
                        return Err(ReviewError::InvalidChoice);
                    }
                    if fields.as_ref().is_some_and(|fields| !bounded_fields(fields)) {
                        return Err(ReviewError::InvalidChoice);
                    }
                }
                _ => return Err(ReviewError::InvalidChoice),
            }
        }
        if matches!(choice, Choice::VisitRequestUrl) {
            return Ok(choice);
        }
        self.submitting = true;
        review.terminal = true;
        review.armed_at = None;
        // The adapter sends to the owner after releasing its borrow; no nested AppKit calls.
        Ok(choice)
    }
    /// Engine terminal wins even when the main thread cannot close its window immediately.
    pub fn invalidate(&mut self, binding: &Binding) {
        if let Some(review) = &mut self.current
            && review.binding == *binding
        {
            review.terminal = true;
            review.armed_at = None;
        }
    }
    pub fn closed(&mut self, now: u64) {
        if let Some(review) = self.current.take() {
            self.last_closed = Some((review.binding.handle, now));
        }
        self.submitting = false;
    }
}
fn bounded_fields(fields: &CodexFields) -> bool {
    match fields {
        CodexFields::Answers(v) => {
            v.len() <= 32
                && v.iter().all(|(_, v)| v.len() <= 32 && v.iter().all(|s| s.len() <= 16 * 1024))
                && v.iter().flat_map(|(_, v)| v).map(String::len).sum::<usize>() <= 64 * 1024
        }
        CodexFields::Content(v) => {
            v.len() <= 32
                && v.iter().all(|(_, v)| match v {
                    rf_code_state::CodexValue::Text(s) => s.len() <= 16 * 1024,
                    _ => true,
                })
        }
    }
}

/// Descriptions and field values stay native. No renderer receives this representation.
pub fn description(content: &Content) -> String {
    match content {
        Content::Consent { text } => text.to_string(),
        Content::Link { url, host } => format!("Open external link\nHost: {host}\n{url}"),
        Content::Delete { title } => format!("Delete conversation?\n{title}"),
        Content::Request(r) => {
            let mut text = format!("{}\n{}", r.method, r.native_params.as_str());
            if let Some(item) = &r.bound_item {
                text.push_str(&format!("\n{}\n{}", item.title, item.body));
            }
            for (i, c) in r.choices.iter().enumerate() {
                text.push_str(&format!("\n{}. {}\n{}", i + 1, c.label, c.response));
            }
            text
        }
    }
}
pub struct FieldInput {
    pub name: String,
    pub label: String,
    pub secret: bool,
}
pub fn fields(content: &Content) -> Vec<FieldInput> {
    match content {
        Content::Request(r) => match &r.ask {
            rf_code_state::CodexAsk::UserInput(q) => q
                .iter()
                .map(|q| FieldInput {
                    name: q.id.clone(),
                    label: format!(
                        "{}\n{}\n{}\nAnswer as JSON string array",
                        q.header,
                        q.question,
                        q.options.join(" / ")
                    ),
                    secret: q.secret,
                })
                .collect(),
            rf_code_state::CodexAsk::Mcp(m) => match &m.mode {
                rf_code_state::McpMode::Form { fields } => fields
                    .iter()
                    .map(|f| FieldInput {
                        name: f.name.clone(),
                        label: format!(
                            "{} [{}{}]",
                            f.title.as_deref().unwrap_or(&f.name),
                            f.kind,
                            if f.required { "; required" } else { "; optional" }
                        ),
                        secret: true,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}
/// JSON values are decoded into the closed native fields model; response/argv is never accepted.
pub fn parse_fields(content: &Content, values: &[(String, String)]) -> Result<Option<CodexFields>, ReviewError> {
    use rf_code_state::{CodexAsk, CodexValue, FiniteNumber, McpMode};
    let expected = fields(content);
    if values.len() != expected.len()
        || values.iter().enumerate().any(|(i, (n, v))| n != &expected[i].name || v.len() > 16 * 1024)
    {
        return Err(ReviewError::InvalidChoice);
    }
    if values.iter().map(|(_, v)| v.len()).sum::<usize>() > 64 * 1024 {
        return Err(ReviewError::InvalidChoice);
    }
    let Content::Request(request) = content else { return Ok(None) };
    match &request.ask {
        CodexAsk::UserInput(questions) => {
            let mut answers = Vec::new();
            for (q, (_, value)) in questions.iter().zip(values) {
                let a: Vec<String> = serde_json::from_str(value).map_err(|_| ReviewError::InvalidChoice)?;
                if a.is_empty()
                    || a.len() > 32
                    || a.iter()
                        .any(|s| s.len() > 16 * 1024 || (!q.other && !q.options.is_empty() && !q.options.contains(s)))
                {
                    return Err(ReviewError::InvalidChoice);
                }
                answers.push((q.id.clone(), a));
            }
            Ok(Some(CodexFields::Answers(answers)))
        }
        CodexAsk::Mcp(m) => {
            let McpMode::Form { fields } = &m.mode else { return Ok(None) };
            let mut content = Vec::new();
            for (f, (_, raw)) in fields.iter().zip(values) {
                if raw.is_empty() {
                    if f.required {
                        return Err(ReviewError::InvalidChoice);
                    }
                    continue;
                }
                // Preserve these constraints for review, but do not accept a value without a validator.
                if f.constraints.pattern.is_some() || f.constraints.format.is_some() {
                    return Err(ReviewError::InvalidChoice);
                }
                let v: serde_json::Value = serde_json::from_str(raw).map_err(|_| ReviewError::InvalidChoice)?;
                let bad = || ReviewError::InvalidChoice;
                let value = match f.kind.as_str() {
                    "string" => {
                        let s = v.as_str().ok_or_else(bad)?;
                        if s.len() > 16 * 1024
                            || f.constraints.min_length.is_some_and(|n| s.chars().count() < (n as usize))
                            || f.constraints.max_length.is_some_and(|n| s.chars().count() > (n as usize))
                            || (!f.constraints.options.is_empty() && !f.constraints.options.iter().any(|(o, _)| o == s))
                        {
                            return Err(bad());
                        }
                        CodexValue::Text(s.to_owned())
                    }
                    "integer" => {
                        let n = v
                            .as_i64()
                            .map(CodexValue::Int)
                            .or_else(|| v.as_u64().map(CodexValue::Unsigned))
                            .ok_or_else(bad)?;
                        check_number(&f.constraints, v.as_f64().ok_or_else(bad)?)?;
                        n
                    }
                    "number" => {
                        let n = v.as_f64().ok_or_else(bad)?;
                        check_number(&f.constraints, n)?;
                        CodexValue::Number(FiniteNumber::new(n).ok_or_else(bad)?)
                    }
                    "boolean" => CodexValue::Bool(v.as_bool().ok_or_else(bad)?),
                    "array" => {
                        let a = v.as_array().ok_or_else(bad)?;
                        if a.len() > 32
                            || f.constraints.min_items.is_some_and(|n| a.len() < (n as usize))
                            || f.constraints.max_items.is_some_and(|n| a.len() > (n as usize))
                        {
                            return Err(bad());
                        }
                        let mut strings = Vec::new();
                        for v in a {
                            let s = v.as_str().ok_or_else(bad)?;
                            if s.len() > 16 * 1024
                                || (!f.constraints.options.is_empty()
                                    && !f.constraints.options.iter().any(|(o, _)| o == s))
                            {
                                return Err(bad());
                            }
                            strings.push(s.to_owned());
                        }
                        CodexValue::Strings(strings)
                    }
                    _ => return Err(bad()),
                };
                content.push((f.name.clone(), value));
            }
            Ok(Some(CodexFields::Content(content)))
        }
        _ => Ok(None),
    }
}
fn check_number(c: &rf_code_state::FieldConstraints, n: f64) -> Result<(), ReviewError> {
    if !n.is_finite() || c.minimum.is_some_and(|m| n < m.value()) || c.maximum.is_some_and(|m| n > m.value()) {
        Err(ReviewError::InvalidChoice)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding() -> Binding {
        Binding { generation: 7, handle: "native-request".into(), revision: 1, window: 1 }
    }
    fn facts() -> Facts {
        Facts {
            app_active: true,
            panel_key: true,
            visible: true,
            unobstructed_by_own_windows: true,
            content_revision: 1,
            fresh_press: true,
            released_prior_input: true,
            repeat: false,
            explicit_focus: true,
            source: Source::Pointer,
        }
    }
    fn ready() -> Presenter {
        let mut p = Presenter::new();
        p.open(binding(), Content::Consent { text: "original" }, 0).unwrap();
        p.observe(facts(), 0);
        p
    }
    #[test]
    fn owner_replacement_keeps_binding_and_requires_a_new_600ms_interval() {
        let mut p = ready();
        let original = p.current().unwrap().binding.clone();
        p.owner_replaced();
        assert!(p.choose(&original, Choice::Continue, facts(), 700).is_err());
        assert!(p.choose(&original, Choice::Continue, facts(), 1299).is_err());
        assert_eq!(p.current().unwrap().binding, original);
        assert!(p.choose(&original, Choice::Continue, facts(), 1300).is_ok());
    }
    #[test]
    fn arming_599_600_and_terminal_once() {
        let mut p = ready();
        assert!(p.choose(&binding(), Choice::Continue, facts(), 599).is_err());
        assert!(p.choose(&binding(), Choice::Continue, facts(), 600).is_ok());
        assert!(p.choose(&binding(), Choice::Continue, facts(), 601).is_err());
    }
    #[test]
    fn keyboard_unknown_repeat_held_and_missing_ax_focus_are_rejected() {
        for source in [Source::Keyboard, Source::Unknown] {
            let mut p = ready();
            let mut f = facts();
            f.source = source;
            assert!(p.choose(&binding(), Choice::Continue, f, 600).is_err());
        }
        for change in 0..4 {
            let mut p = ready();
            let mut f = facts();
            match change {
                0 => f.repeat = true,
                1 => f.fresh_press = false,
                2 => f.released_prior_input = false,
                _ => {
                    f.source = Source::ExplicitAx;
                    f.explicit_focus = false;
                }
            }
            assert!(p.choose(&binding(), Choice::Continue, f, 600).is_err());
        }
    }
    #[test]
    fn explicit_ax_focus_can_confirm_after_arming() {
        let mut p = ready();
        let mut f = facts();
        f.source = Source::ExplicitAx;
        assert!(p.choose(&binding(), Choice::Continue, f, 600).is_ok());
    }
    #[test]
    fn focus_loss_visibility_revision_and_generation_disarm() {
        for change in 0..5 {
            let mut p = ready();
            let mut f = facts();
            match change {
                0 => f.app_active = false,
                1 => f.panel_key = false,
                2 => f.visible = false,
                3 => f.unobstructed_by_own_windows = false,
                _ => f.content_revision = 2,
            }
            p.observe(f, 599);
            assert!(p.choose(&binding(), Choice::Continue, facts(), 600).is_err());
        }
        let mut p = ready();
        let mut b = binding();
        b.generation = 8;
        assert!(p.choose(&b, Choice::Continue, facts(), 600).is_err());
    }
    #[test]
    fn duplicate_open_preserves_original_arm_and_invalidate_beats_click() {
        let mut p = ready();
        assert_eq!(p.open(binding(), Content::Consent { text: "replacement" }, 599), Ok(false));
        assert!(matches!(&p.current().unwrap().content, Content::Consent { text: "original" }));
        p.invalidate(&binding());
        assert!(p.choose(&binding(), Choice::Continue, facts(), 600).is_err());
    }
    #[test]
    fn rate_limits_one_panel_reopen_and_rolling_six() {
        let mut p = ready();
        let mut other = binding();
        other.handle = "other".into();
        assert_eq!(p.open(other, Content::Consent { text: "x" }, 1000), Err(ReviewError::Busy));
        p.closed(600);
        assert_eq!(p.open(binding(), Content::Consent { text: "x" }, 2599), Err(ReviewError::RateLimited));
        assert!(p.open(binding(), Content::Consent { text: "x" }, 2600).is_ok());
        p.closed(2600);
        for i in 2..6 {
            assert!(p.open(binding(), Content::Consent { text: "x" }, i * 2600).is_ok());
            p.closed(i * 2600);
        }
        assert_eq!(p.open(binding(), Content::Consent { text: "x" }, 6 * 2600), Err(ReviewError::RateLimited));
    }
    #[test]
    fn dismiss_does_not_need_arming_but_binding_still_must_match() {
        let mut p = Presenter::new();
        p.open(binding(), Content::Consent { text: "x" }, 0).unwrap();
        assert!(p.choose(&binding(), Choice::Dismiss, facts(), 1).is_ok());
    }
    fn request(ask: rf_code_state::CodexAsk) -> Content {
        Content::Request(Box::new(CodexRequest {
            native_params: rf_code_state::NativeText::new("{\"original\":true}".into()),
            key: rf_code_state::CodexKey { generation: 7, id: rf_code_state::RequestId::Int(1) },
            session_id: "session".into(),
            root_thread_id: Some("root".into()),
            method: "original/method".into(),
            thread_id: Some("root".into()),
            turn_id: Some("turn".into()),
            item_id: None,
            known_thread: true,
            choices: Vec::new(),
            form: true,
            bound_item: None,
            deadline_ms: 60000,
            ask,
        }))
    }
    #[test]
    fn original_native_description_and_secret_answers_stay_typed() {
        let c = request(rf_code_state::CodexAsk::UserInput(vec![rf_code_state::CodexQuestion {
            id: "q".into(),
            header: "Question".into(),
            question: "Choose".into(),
            options: vec!["a".into()],
            option_descriptions: vec![Some("A".into())],
            other: false,
            secret: true,
        }]));
        assert!(description(&c).contains("{\"original\":true}"));
        assert!(fields(&c)[0].secret);
        assert!(matches!(parse_fields(&c, &[("q".into(), "[\"a\"]".into())]), Ok(Some(CodexFields::Answers(_)))));
        for v in ["[\"other\"]", "true", "{\"response\":1}"] {
            assert!(parse_fields(&c, &[("q".into(), v.into())]).is_err());
        }
    }
    #[test]
    fn mcp_number_enum_array_bounds_and_wrong_type() {
        use rf_code_state::*;
        let cs =
            FieldConstraints { minimum: FiniteNumber::new(1.), maximum: FiniteNumber::new(2.), ..Default::default() };
        let c = request(CodexAsk::Mcp(McpAsk {
            server: "s".into(),
            message: "m".into(),
            mode: McpMode::Form {
                fields: vec![CodexField {
                    name: "n".into(),
                    title: None,
                    kind: "number".into(),
                    required: true,
                    constraints: cs,
                }],
            },
        }));
        assert!(matches!(parse_fields(&c, &[("n".into(), "1.5".into())]), Ok(Some(CodexFields::Content(_)))));
        for v in ["0", "3", "true", "\"1.5\"", ""] {
            assert!(parse_fields(&c, &[("n".into(), v.into())]).is_err());
        }
        let c = request(CodexAsk::Mcp(McpAsk {
            server: "s".into(),
            message: "m".into(),
            mode: McpMode::Form {
                fields: vec![CodexField {
                    name: "n".into(),
                    title: None,
                    kind: "array".into(),
                    required: true,
                    constraints: FieldConstraints {
                        min_items: Some(1),
                        max_items: Some(2),
                        options: vec![("a".into(), None)],
                        ..Default::default()
                    },
                }],
            },
        }));
        assert!(parse_fields(&c, &[("n".into(), "[\"a\"]".into())]).is_ok());
        for v in ["[]", "[\"b\"]", "[1]", "[\"a\",\"a\",\"a\"]"] {
            assert!(parse_fields(&c, &[("n".into(), v.into())]).is_err());
        }
    }
    #[test]
    fn callback_field_limits_and_wrong_order_fail_closed() {
        let c = Content::Consent { text: "x" };
        assert!(parse_fields(&c, &[("response".into(), "true".into())]).is_err());
        assert!(parse_fields(&c, &[]).unwrap().is_none());
    }
    #[test]
    fn unsupported_pattern_or_format_cannot_silently_accept_a_form_value() {
        use rf_code_state::*;
        for constraints in [
            FieldConstraints { pattern: Some("^[a-z]+$".into()), ..Default::default() },
            FieldConstraints { format: Some("email".into()), ..Default::default() },
        ] {
            let c = request(CodexAsk::Mcp(McpAsk {
                server: "s".into(),
                message: "m".into(),
                mode: McpMode::Form {
                    fields: vec![CodexField {
                        name: "s".into(),
                        title: None,
                        kind: "string".into(),
                        required: true,
                        constraints,
                    }],
                },
            }));
            assert!(parse_fields(&c, &[("s".into(), "\"123\"".into())]).is_err());
        }
    }
}

/// One terminal delivery for a native presentation, including synchronous/async open failure.
#[derive(Default)]
pub struct CompletionGate(std::sync::atomic::AtomicBool);
impl CompletionGate {
    pub fn claim(&self, terminal: bool) -> bool {
        use std::sync::atomic::Ordering;
        if terminal {
            self.0.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok()
        } else {
            !self.0.load(Ordering::Acquire)
        }
    }
}
#[cfg(test)]
mod delivery_tests {
    #[test]
    fn presentation_failure_and_duplicate_terminal_deliver_once() {
        let gate = super::CompletionGate::default();
        assert!(gate.claim(false));
        assert!(gate.claim(false));
        assert!(gate.claim(true));
        assert!(!gate.claim(true));
        assert!(!gate.claim(false));
    }
}
