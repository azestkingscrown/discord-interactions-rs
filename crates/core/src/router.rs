//! Interaction router supporting slash commands (including subcommands & subcommand groups),
//! autocomplete, stateless `custom_id` exact/prefix/template matching for components and modals,
//! command JSON export, and both `Send + Sync` ([`Router`]) and `!Send` ([`LocalRouter`]) runtimes.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;

use crate::DispatchOutcome;
use crate::builders::Permissions;
use crate::model::{
    ApplicationCommandData, ApplicationCommandType, CommandDefinition, Interaction,
    InteractionResponse, InteractionType, MessageComponentData, ModalSubmitData,
};

/// Return type for router pre-dispatch guards/middleware.
///
/// - [`ControlFlow::Continue`]`(interaction)` proceeds to the next guard or route handler.
/// - [`ControlFlow::Break`]`(response)` short-circuits dispatch and immediately returns `response`.
pub type GuardFlow = ControlFlow<InteractionResponse, Interaction>;

/// Reusable built-in guards for [`Router::guard`] and [`LocalRouter::guard`].
pub mod guard {
    use super::{GuardFlow, Interaction, InteractionResponse, Permissions};
    use std::ops::ControlFlow;

    /// Rejects interactions invoked outside of a guild (e.g. DMs) with an ephemeral message.
    pub fn guild_only(
        denied_message: impl Into<String>,
    ) -> impl Fn(Interaction) -> GuardFlow + Send + Sync + 'static {
        let msg = denied_message.into();
        move |interaction| {
            if interaction.guild_id.is_some() {
                ControlFlow::Continue(interaction)
            } else {
                ControlFlow::Break(InteractionResponse::ephemeral_message(msg.clone()))
            }
        }
    }

    /// Requires the invoking guild member to hold `required` permissions (honoring `ADMINISTRATOR`).
    pub fn require_member_permissions(
        required: Permissions,
        denied_message: impl Into<String>,
    ) -> impl Fn(Interaction) -> GuardFlow + Send + Sync + 'static {
        let msg = denied_message.into();
        move |interaction| {
            let allowed = interaction
                .member_permissions_flags()
                .is_some_and(|perms| perms.contains_effective(required));
            if allowed {
                ControlFlow::Continue(interaction)
            } else {
                ControlFlow::Break(InteractionResponse::ephemeral_message(msg.clone()))
            }
        }
    }

    /// Requires the bot application itself to hold `required` permissions in the interaction channel.
    pub fn require_app_permissions(
        required: Permissions,
        denied_message: impl Into<String>,
    ) -> impl Fn(Interaction) -> GuardFlow + Send + Sync + 'static {
        let msg = denied_message.into();
        move |interaction| {
            let allowed = interaction
                .app_permissions_flags()
                .is_some_and(|perms| perms.contains_effective(required));
            if allowed {
                ControlFlow::Continue(interaction)
            } else {
                ControlFlow::Break(InteractionResponse::ephemeral_message(msg.clone()))
            }
        }
    }
}

/// Boxed `Send` deferred background task future (for multi-threaded runtimes like Tokio/Axum).
pub type BoxTask = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Boxed `!Send` deferred background task future (for single-threaded WASM runtimes like Cloudflare Workers).
pub type LocalBoxTask = Pin<Box<dyn Future<Output = ()> + 'static>>;

/// Errors returned during interaction routing or handler execution.
#[derive(Debug, thiserror::Error)]
pub enum RouterError<E> {
    #[error("failed to parse interaction data: {0}")]
    InvalidData(#[from] serde_json::Error),
    #[error("missing interaction data for {0:?}")]
    MissingData(InteractionType),
    #[error("no matching route for {0}")]
    NotFound(String),
    #[error("handler error: {0}")]
    Handler(E),
}

/// Errors returned when parsing a [`CustomIdPattern`] template string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("custom_id pattern must not be empty")]
    EmptyPattern,
    #[error("unclosed '{{' in custom_id template")]
    UnclosedBrace,
    #[error("unexpected '}}' in custom_id template")]
    UnmatchedClosingBrace,
    #[error("empty parameter name '{{}}' in custom_id template")]
    EmptyParamName,
    #[error("adjacent parameters without a literal separator in custom_id template")]
    AdjacentParams,
    #[error("duplicate parameter name '{0}' in custom_id template")]
    DuplicateParamName(String),
}

/// Canonical command routing key supporting slash commands (with subcommands & groups) as well
/// as User and Message context-menu commands without name collisions.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommandKey {
    pub kind: ApplicationCommandType,
    pub command: String,
    pub group: Option<String>,
    pub subcommand: Option<String>,
}

impl CommandKey {
    /// Creates a top-level slash (`CHAT_INPUT`) command key (e.g. `"ping"`).
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            kind: ApplicationCommandType::ChatInput,
            command: command.into(),
            group: None,
            subcommand: None,
        }
    }

    /// Creates a `USER` context-menu command key.
    pub fn user(command: impl Into<String>) -> Self {
        Self {
            kind: ApplicationCommandType::User,
            command: command.into(),
            group: None,
            subcommand: None,
        }
    }

    /// Creates a `MESSAGE` context-menu command key.
    pub fn message(command: impl Into<String>) -> Self {
        Self {
            kind: ApplicationCommandType::Message,
            command: command.into(),
            group: None,
            subcommand: None,
        }
    }

    /// Creates a command key with an explicit [`ApplicationCommandType`].
    pub fn with_kind(kind: ApplicationCommandType, command: impl Into<String>) -> Self {
        Self {
            kind,
            command: command.into(),
            group: None,
            subcommand: None,
        }
    }

    /// Creates a subcommand key (e.g. `"admin"`, `"ban"`).
    pub fn subcommand(command: impl Into<String>, subcommand: impl Into<String>) -> Self {
        Self {
            kind: ApplicationCommandType::ChatInput,
            command: command.into(),
            group: None,
            subcommand: Some(subcommand.into()),
        }
    }

    /// Creates a subcommand group key (e.g. `"admin"`, `"user"`, `"ban"`).
    pub fn subcommand_group(
        command: impl Into<String>,
        group: impl Into<String>,
        subcommand: impl Into<String>,
    ) -> Self {
        Self {
            kind: ApplicationCommandType::ChatInput,
            command: command.into(),
            group: Some(group.into()),
            subcommand: Some(subcommand.into()),
        }
    }

    /// Parses a space-separated slash command path (`"ping"`, `"admin ban"`, or `"admin user ban"`).
    pub fn parse_path(path: &str) -> Self {
        let parts: Vec<&str> = path.split_whitespace().collect();
        match parts.as_slice() {
            [cmd, group, sub, ..] => Self::subcommand_group(*cmd, *group, *sub),
            [cmd, sub] => Self::subcommand(*cmd, *sub),
            [cmd] => Self::new(*cmd),
            [] => Self::new(""),
        }
    }
}

impl From<&str> for CommandKey {
    fn from(value: &str) -> Self {
        Self::parse_path(value)
    }
}

impl From<String> for CommandKey {
    fn from(value: String) -> Self {
        Self::parse_path(&value)
    }
}

impl fmt::Display for CommandKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.group, &self.subcommand) {
            (Some(group), Some(sub)) => write!(f, "{} {} {}", self.command, group, sub),
            (None, Some(sub)) => write!(f, "{} {}", self.command, sub),
            _ => write!(f, "{}", self.command),
        }
    }
}

/// Extracted parameters from a matched [`CustomIdPattern`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteParams {
    params: HashMap<String, String>,
    remainder: Option<String>,
}

impl RouteParams {
    /// Gets a named template parameter (e.g. `"poll_id"` from `"poll:vote:{poll_id}:{choice}"`).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.params.get(name).map(String::as_str)
    }

    /// Parses a named template parameter into `T` via [`FromStr`].
    pub fn get_parsed<T: FromStr>(&self, name: &str) -> Option<Result<T, T::Err>> {
        self.get(name).map(str::parse)
    }

    /// Returns the suffix captured after a prefix pattern match.
    pub fn remainder(&self) -> Option<&str> {
        self.remainder.as_deref()
    }

    /// Returns all named parameters.
    pub fn entries(&self) -> &HashMap<String, String> {
        &self.params
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TemplateSegment {
    Literal(String),
    Param(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternKind {
    Exact(String),
    Prefix(String),
    Template {
        segments: Vec<TemplateSegment>,
        static_len: usize,
    },
}

/// Pattern for matching component or modal `custom_id` strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomIdPattern(PatternKind);

impl CustomIdPattern {
    /// Matches only the exact `custom_id`.
    pub fn exact(id: impl Into<String>) -> Self {
        Self(PatternKind::Exact(id.into()))
    }

    /// Matches any `custom_id` starting with `prefix`, storing the suffix in
    /// [`RouteParams::remainder`].
    pub fn prefix(prefix: impl Into<String>) -> Self {
        Self(PatternKind::Prefix(prefix.into()))
    }

    /// Parses a parameterized template such as `"poll:vote:{poll_id}:{choice}"`.
    pub fn template(pattern: &str) -> Result<Self, PatternError> {
        if pattern.is_empty() {
            return Err(PatternError::EmptyPattern);
        }

        let mut segments = Vec::new();
        let mut seen_params = Vec::new();
        let mut literal = String::new();
        let mut static_len = 0usize;
        let mut chars = pattern.chars().peekable();

        while let Some(ch) = chars.next() {
            match ch {
                '{' => {
                    if !literal.is_empty() {
                        static_len += literal.len();
                        segments.push(TemplateSegment::Literal(std::mem::take(&mut literal)));
                    } else if matches!(segments.last(), Some(TemplateSegment::Param(_))) {
                        return Err(PatternError::AdjacentParams);
                    }

                    let mut name = String::new();
                    let mut closed = false;
                    for inner in chars.by_ref() {
                        if inner == '}' {
                            closed = true;
                            break;
                        }
                        if inner == '{' {
                            return Err(PatternError::UnclosedBrace);
                        }
                        name.push(inner);
                    }
                    if !closed {
                        return Err(PatternError::UnclosedBrace);
                    }
                    if name.is_empty() {
                        return Err(PatternError::EmptyParamName);
                    }
                    if seen_params.iter().any(|existing| existing == &name) {
                        return Err(PatternError::DuplicateParamName(name));
                    }
                    seen_params.push(name.clone());
                    segments.push(TemplateSegment::Param(name));
                }
                '}' => return Err(PatternError::UnmatchedClosingBrace),
                other => literal.push(other),
            }
        }

        if !literal.is_empty() {
            static_len += literal.len();
            segments.push(TemplateSegment::Literal(literal));
        }

        if !segments
            .iter()
            .any(|seg| matches!(seg, TemplateSegment::Param(_)))
        {
            return Ok(Self::exact(pattern));
        }

        Ok(Self(PatternKind::Template {
            segments,
            static_len,
        }))
    }

    /// Parses a convenient shorthand string:
    /// - `"prefix:*"` -> prefix match (`"prefix:"`)
    /// - `"poll:{id}:{choice}"` -> parameterized template match
    /// - `"exact_id"` -> exact match
    pub fn parse(pattern: &str) -> Result<Self, PatternError> {
        if pattern.is_empty() {
            return Err(PatternError::EmptyPattern);
        }
        if let Some(prefix) = pattern.strip_suffix('*')
            && !prefix.contains('{')
            && !prefix.contains('}')
        {
            return Ok(Self::prefix(prefix));
        }
        if pattern.contains('{') || pattern.contains('}') {
            return Self::template(pattern);
        }
        Ok(Self::exact(pattern))
    }

    /// Attempts to match `custom_id`, returning extracted [`RouteParams`] on success.
    pub fn matches(&self, custom_id: &str) -> Option<RouteParams> {
        match &self.0 {
            PatternKind::Exact(expected) => (custom_id == expected).then(RouteParams::default),
            PatternKind::Prefix(prefix) => custom_id.strip_prefix(prefix).map(|rest| RouteParams {
                params: HashMap::new(),
                remainder: Some(rest.to_owned()),
            }),
            PatternKind::Template { segments, .. } => match_template(segments, custom_id),
        }
    }

    /// Precedence key used to sort more specific patterns ahead of broader ones.
    fn specificity(&self) -> (u8, usize) {
        match &self.0 {
            PatternKind::Exact(s) => (3, s.len()),
            PatternKind::Template { static_len, .. } => (2, *static_len),
            PatternKind::Prefix(p) => (1, p.len()),
        }
    }
}

fn match_template(segments: &[TemplateSegment], input: &str) -> Option<RouteParams> {
    let mut rest = input;
    let mut params = HashMap::new();

    for (idx, seg) in segments.iter().enumerate() {
        match seg {
            TemplateSegment::Literal(lit) => {
                rest = rest.strip_prefix(lit.as_str())?;
            }
            TemplateSegment::Param(name) => {
                let next_lit = segments.get(idx + 1).and_then(|next| match next {
                    TemplateSegment::Literal(lit) => Some(lit.as_str()),
                    TemplateSegment::Param(_) => None,
                });
                match next_lit {
                    Some(delim) => {
                        let pos = rest.find(delim)?;
                        if pos == 0 {
                            return None;
                        }
                        params.insert(name.clone(), rest[..pos].to_owned());
                        rest = &rest[pos..];
                    }
                    None => {
                        if rest.is_empty() {
                            return None;
                        }
                        params.insert(name.clone(), rest.to_owned());
                        rest = "";
                    }
                }
            }
        }
    }

    if !rest.is_empty() {
        return None;
    }

    Some(RouteParams {
        params,
        remainder: None,
    })
}

/// Context passed to slash / context-menu command handlers.
#[derive(Debug, Clone)]
pub struct CommandContext {
    pub interaction: Interaction,
    pub data: ApplicationCommandData,
}

/// Context passed to autocomplete handlers.
#[derive(Debug, Clone)]
pub struct AutocompleteContext {
    pub interaction: Interaction,
    pub data: ApplicationCommandData,
}

/// Context passed to message component (button / select menu) handlers.
#[derive(Debug, Clone)]
pub struct ComponentContext {
    pub interaction: Interaction,
    pub data: MessageComponentData,
    pub params: RouteParams,
}

/// Context passed to modal submit handlers.
#[derive(Debug, Clone)]
pub struct ModalContext {
    pub interaction: Interaction,
    pub data: ModalSubmitData,
    pub params: RouteParams,
}

/// Shared route lookup table generic over handler representations so [`Router`] (`Send + Sync`)
/// and [`LocalRouter`] (`!Send`) share 100% of command, subcommand, and `custom_id` matching logic.
struct RouteTable<CmdH, AutoH, CompH, ModalH, FallH> {
    commands: HashMap<CommandKey, CmdH>,
    autocompletes: HashMap<CommandKey, AutoH>,
    components: Vec<(CustomIdPattern, CompH)>,
    modals: Vec<(CustomIdPattern, ModalH)>,
    fallback: Option<FallH>,
    command_definitions: Vec<CommandDefinition>,
}

enum ResolvedRoute<'a, CmdH, AutoH, CompH, ModalH, FallH> {
    Ping,
    Command(&'a CmdH, CommandContext),
    Autocomplete(&'a AutoH, AutocompleteContext),
    Component(&'a CompH, ComponentContext),
    Modal(&'a ModalH, ModalContext),
    Fallback(&'a FallH, Interaction),
}

impl<CmdH, AutoH, CompH, ModalH, FallH> Default for RouteTable<CmdH, AutoH, CompH, ModalH, FallH> {
    fn default() -> Self {
        Self {
            commands: HashMap::new(),
            autocompletes: HashMap::new(),
            components: Vec::new(),
            modals: Vec::new(),
            fallback: None,
            command_definitions: Vec::new(),
        }
    }
}

impl<CmdH, AutoH, CompH, ModalH, FallH> RouteTable<CmdH, AutoH, CompH, ModalH, FallH> {
    fn insert_component(&mut self, pattern: CustomIdPattern, handler: CompH) {
        self.components.push((pattern, handler));
        // Stable sort descending by specificity so Exact > Template > Prefix (longest first).
        self.components
            .sort_by_key(|(a, _)| std::cmp::Reverse(a.specificity()));
    }

    fn insert_modal(&mut self, pattern: CustomIdPattern, handler: ModalH) {
        self.modals.push((pattern, handler));
        self.modals
            .sort_by_key(|(a, _)| std::cmp::Reverse(a.specificity()));
    }

    fn lookup_command<'a, H>(
        map: &'a HashMap<CommandKey, H>,
        data: &ApplicationCommandData,
    ) -> Option<&'a H> {
        if data.kind != ApplicationCommandType::ChatInput {
            return map.get(&CommandKey::with_kind(data.kind, &data.name));
        }
        let path = data.command_path();
        if let (Some(group), Some(sub)) = (path.group, path.subcommand) {
            if let Some(h) = map.get(&CommandKey::subcommand_group(path.command, group, sub)) {
                return Some(h);
            }
            if let Some(h) = map.get(&CommandKey::subcommand(path.command, group)) {
                return Some(h);
            }
        } else if let Some(sub) = path.subcommand
            && let Some(h) = map.get(&CommandKey::subcommand(path.command, sub))
        {
            return Some(h);
        }
        map.get(&CommandKey::new(path.command))
    }

    fn resolve<E>(
        &self,
        interaction: Interaction,
    ) -> Result<ResolvedRoute<'_, CmdH, AutoH, CompH, ModalH, FallH>, RouterError<E>> {
        match interaction.kind {
            InteractionType::Ping => Ok(ResolvedRoute::Ping),
            InteractionType::ApplicationCommand => {
                let data = interaction.command_data()?.ok_or(RouterError::MissingData(
                    InteractionType::ApplicationCommand,
                ))?;
                if let Some(handler) = Self::lookup_command(&self.commands, &data) {
                    return Ok(ResolvedRoute::Command(
                        handler,
                        CommandContext { interaction, data },
                    ));
                }
                if let Some(fallback) = &self.fallback {
                    return Ok(ResolvedRoute::Fallback(fallback, interaction));
                }
                Err(RouterError::NotFound(format!(
                    "command '{}'",
                    data.command_path().full_name()
                )))
            }
            InteractionType::ApplicationCommandAutocomplete => {
                let data = interaction.command_data()?.ok_or(RouterError::MissingData(
                    InteractionType::ApplicationCommandAutocomplete,
                ))?;
                if let Some(handler) = Self::lookup_command(&self.autocompletes, &data) {
                    return Ok(ResolvedRoute::Autocomplete(
                        handler,
                        AutocompleteContext { interaction, data },
                    ));
                }
                if let Some(fallback) = &self.fallback {
                    return Ok(ResolvedRoute::Fallback(fallback, interaction));
                }
                Err(RouterError::NotFound(format!(
                    "autocomplete '{}'",
                    data.command_path().full_name()
                )))
            }
            InteractionType::MessageComponent => {
                let data = interaction
                    .component_data()?
                    .ok_or(RouterError::MissingData(InteractionType::MessageComponent))?;
                for (pattern, handler) in &self.components {
                    if let Some(params) = pattern.matches(&data.custom_id) {
                        return Ok(ResolvedRoute::Component(
                            handler,
                            ComponentContext {
                                interaction,
                                data,
                                params,
                            },
                        ));
                    }
                }
                if let Some(fallback) = &self.fallback {
                    return Ok(ResolvedRoute::Fallback(fallback, interaction));
                }
                Err(RouterError::NotFound(format!(
                    "component '{}'",
                    data.custom_id
                )))
            }
            InteractionType::ModalSubmit => {
                let data = interaction
                    .modal_data()?
                    .ok_or(RouterError::MissingData(InteractionType::ModalSubmit))?;
                for (pattern, handler) in &self.modals {
                    if let Some(params) = pattern.matches(&data.custom_id) {
                        return Ok(ResolvedRoute::Modal(
                            handler,
                            ModalContext {
                                interaction,
                                data,
                                params,
                            },
                        ));
                    }
                }
                if let Some(fallback) = &self.fallback {
                    return Ok(ResolvedRoute::Fallback(fallback, interaction));
                }
                Err(RouterError::NotFound(format!("modal '{}'", data.custom_id)))
            }
            InteractionType::Unknown(code) => {
                if let Some(fallback) = &self.fallback {
                    return Ok(ResolvedRoute::Fallback(fallback, interaction));
                }
                Err(RouterError::NotFound(format!(
                    "unknown interaction type {code}"
                )))
            }
        }
    }
}

type BoxFutureSend<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type BoxFutureLocal<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

type SendHandler<Ctx, E> =
    Box<dyn Fn(Ctx) -> BoxFutureSend<'static, Result<DispatchOutcome<BoxTask>, E>> + Send + Sync>;
type LocalHandler<Ctx, E> =
    Box<dyn Fn(Ctx) -> BoxFutureLocal<'static, Result<DispatchOutcome<LocalBoxTask>, E>>>;

type SendErrorHook<E> = Box<dyn Fn(&RouterError<E>) -> InteractionResponse + Send + Sync>;
type LocalErrorHook<E> = Box<dyn Fn(&RouterError<E>) -> InteractionResponse>;

type SendGuard = Box<dyn Fn(Interaction) -> GuardFlow + Send + Sync>;
type LocalGuard = Box<dyn Fn(Interaction) -> GuardFlow>;

type SendRouteTable<E> = RouteTable<
    SendHandler<CommandContext, E>,
    SendHandler<AutocompleteContext, E>,
    SendHandler<ComponentContext, E>,
    SendHandler<ModalContext, E>,
    SendHandler<Interaction, E>,
>;

type LocalRouteTable<E> = RouteTable<
    LocalHandler<CommandContext, E>,
    LocalHandler<AutocompleteContext, E>,
    LocalHandler<ComponentContext, E>,
    LocalHandler<ModalContext, E>,
    LocalHandler<Interaction, E>,
>;

/// Thread-safe (`Send + Sync`) interaction router suited for Tokio / Axum servers.
pub struct Router<E = String> {
    table: SendRouteTable<E>,
    guards: Vec<SendGuard>,
    error_hook: Option<SendErrorHook<E>>,
}

impl<E: 'static> Default for Router<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: 'static> Router<E> {
    pub fn new() -> Self {
        Self {
            table: RouteTable::default(),
            guards: Vec::new(),
            error_hook: None,
        }
    }

    /// Registers a pre-dispatch guard/middleware executed in order for all non-PING interactions.
    pub fn guard<G>(mut self, guard: G) -> Self
    where
        G: Fn(Interaction) -> GuardFlow + Send + Sync + 'static,
    {
        self.guards.push(Box::new(guard));
        self
    }

    /// Registers an immediate handler for a slash or context-menu command (`"ping"`, `"admin ban"`,
    /// `"admin user ban"`).
    pub fn command<F, Fut>(mut self, path: impl Into<CommandKey>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.table.commands.insert(
            path.into(),
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    /// Registers a command handler capable of returning either an immediate or deferred response.
    pub fn command_deferred<F, Fut, TaskFut>(
        mut self,
        path: impl Into<CommandKey>,
        handler: F,
    ) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
        TaskFut: Future<Output = ()> + Send + 'static,
    {
        self.table.commands.insert(
            path.into(),
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move {
                    fut.await
                        .map(|outcome| outcome.map_task(|task| Box::pin(task) as BoxTask))
                })
            }),
        );
        self
    }

    /// Registers an immediate `USER` context-menu command handler.
    pub fn user_command<F, Fut>(self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.command(CommandKey::user(name), handler)
    }

    /// Registers a deferred-capable `USER` context-menu command handler.
    pub fn user_command_deferred<F, Fut, TaskFut>(self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
        TaskFut: Future<Output = ()> + Send + 'static,
    {
        self.command_deferred(CommandKey::user(name), handler)
    }

    /// Registers an immediate `MESSAGE` context-menu command handler.
    pub fn message_command<F, Fut>(self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.command(CommandKey::message(name), handler)
    }

    /// Registers a deferred-capable `MESSAGE` context-menu command handler.
    pub fn message_command_deferred<F, Fut, TaskFut>(
        self,
        name: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
        TaskFut: Future<Output = ()> + Send + 'static,
    {
        self.command_deferred(CommandKey::message(name), handler)
    }

    /// Registers a command definition alongside an immediate top-level command handler
    /// (automatically matching `ChatInput`, `User`, or `Message` command type).
    pub fn command_with_def<F, Fut>(mut self, definition: CommandDefinition, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        let kind = definition.kind.unwrap_or(ApplicationCommandType::ChatInput);
        let key = CommandKey::with_kind(kind, definition.name.clone());
        self.table.command_definitions.push(definition);
        self.command(key, handler)
    }

    /// Adds a [`CommandDefinition`] for registration JSON export without binding a single handler
    /// (useful for commands with subcommands whose handlers are registered separately).
    pub fn register_command_definition(mut self, definition: CommandDefinition) -> Self {
        self.table.command_definitions.push(definition);
        self
    }

    /// Registers an autocomplete handler for a command or subcommand path.
    pub fn autocomplete<F, Fut>(mut self, path: impl Into<CommandKey>, handler: F) -> Self
    where
        F: Fn(AutocompleteContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.table.autocompletes.insert(
            path.into(),
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    /// Registers an immediate message component handler using a [`CustomIdPattern`].
    pub fn component<F, Fut>(mut self, pattern: CustomIdPattern, handler: F) -> Self
    where
        F: Fn(ComponentContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.table.insert_component(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    /// Registers a deferred-capable message component handler using a [`CustomIdPattern`].
    pub fn component_deferred<F, Fut, TaskFut>(
        mut self,
        pattern: CustomIdPattern,
        handler: F,
    ) -> Self
    where
        F: Fn(ComponentContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
        TaskFut: Future<Output = ()> + Send + 'static,
    {
        self.table.insert_component(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move {
                    fut.await
                        .map(|outcome| outcome.map_task(|task| Box::pin(task) as BoxTask))
                })
            }),
        );
        self
    }

    /// Registers an immediate modal submit handler using a [`CustomIdPattern`].
    pub fn modal<F, Fut>(mut self, pattern: CustomIdPattern, handler: F) -> Self
    where
        F: Fn(ModalContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.table.insert_modal(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    /// Registers a deferred-capable modal submit handler using a [`CustomIdPattern`].
    pub fn modal_deferred<F, Fut, TaskFut>(mut self, pattern: CustomIdPattern, handler: F) -> Self
    where
        F: Fn(ModalContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
        TaskFut: Future<Output = ()> + Send + 'static,
    {
        self.table.insert_modal(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move {
                    fut.await
                        .map(|outcome| outcome.map_task(|task| Box::pin(task) as BoxTask))
                })
            }),
        );
        self
    }

    /// Registers a fallback handler invoked when no specific route matches.
    pub fn fallback<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(Interaction) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    {
        self.table.fallback = Some(Box::new(move |interaction| {
            let fut = handler(interaction);
            Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
        }));
        self
    }

    /// Registers a deferred-capable fallback handler invoked when no specific route matches.
    pub fn fallback_deferred<F, Fut, TaskFut>(mut self, handler: F) -> Self
    where
        F: Fn(Interaction) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
        TaskFut: Future<Output = ()> + Send + 'static,
    {
        self.table.fallback = Some(Box::new(move |interaction| {
            let fut = handler(interaction);
            Box::pin(async move {
                fut.await
                    .map(|outcome| outcome.map_task(|task| Box::pin(task) as BoxTask))
            })
        }));
        self
    }

    /// Registers a custom error hook that converts [`RouterError`] into an [`InteractionResponse`].
    pub fn on_error<F>(mut self, hook: F) -> Self
    where
        F: Fn(&RouterError<E>) -> InteractionResponse + Send + Sync + 'static,
    {
        self.error_hook = Some(Box::new(hook));
        self
    }

    /// Wraps this router in an [`Arc`] for cheap cloning across HTTP handlers.
    pub fn into_shared(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// Returns registered [`CommandDefinition`] entries.
    pub fn command_definitions(&self) -> &[CommandDefinition] {
        &self.table.command_definitions
    }

    /// Serializes registered [`CommandDefinition`] entries to pretty JSON for Discord's bulk
    /// command overwrite API.
    pub fn export_commands_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.table.command_definitions)
    }

    /// Dispatches an interaction, returning `Err(RouterError)` on routing or handler failure
    /// unless an `on_error` hook was configured.
    pub async fn dispatch(
        &self,
        mut interaction: Interaction,
    ) -> Result<DispatchOutcome<BoxTask>, RouterError<E>> {
        if interaction.kind == InteractionType::Ping {
            return Ok(DispatchOutcome::Immediate(InteractionResponse::pong()));
        }

        for guard in &self.guards {
            match guard(interaction) {
                ControlFlow::Continue(next) => interaction = next,
                ControlFlow::Break(resp) => return Ok(DispatchOutcome::Immediate(resp)),
            }
        }

        let result = match self.table.resolve(interaction) {
            Ok(ResolvedRoute::Ping) => Ok(DispatchOutcome::Immediate(InteractionResponse::pong())),
            Ok(ResolvedRoute::Command(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Autocomplete(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Component(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Modal(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Fallback(h, inter)) => h(inter).await.map_err(RouterError::Handler),
            Err(err) => Err(err),
        };

        match result {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                if let Some(hook) = &self.error_hook {
                    Ok(DispatchOutcome::Immediate(hook(&err)))
                } else {
                    Err(err)
                }
            }
        }
    }
}

/// Single-threaded (`!Send`) interaction router suited for Cloudflare Workers / WASM runtimes.
pub struct LocalRouter<E = String> {
    table: LocalRouteTable<E>,
    guards: Vec<LocalGuard>,
    error_hook: Option<LocalErrorHook<E>>,
}

impl<E: 'static> Default for LocalRouter<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: 'static> LocalRouter<E> {
    pub fn new() -> Self {
        Self {
            table: RouteTable::default(),
            guards: Vec::new(),
            error_hook: None,
        }
    }

    /// Registers a pre-dispatch guard/middleware executed in order for all non-PING interactions.
    pub fn guard<G>(mut self, guard: G) -> Self
    where
        G: Fn(Interaction) -> GuardFlow + 'static,
    {
        self.guards.push(Box::new(guard));
        self
    }

    pub fn command<F, Fut>(mut self, path: impl Into<CommandKey>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.table.commands.insert(
            path.into(),
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    pub fn command_deferred<F, Fut, TaskFut>(
        mut self,
        path: impl Into<CommandKey>,
        handler: F,
    ) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + 'static,
        TaskFut: Future<Output = ()> + 'static,
    {
        self.table.commands.insert(
            path.into(),
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move {
                    fut.await
                        .map(|outcome| outcome.map_task(|task| Box::pin(task) as LocalBoxTask))
                })
            }),
        );
        self
    }

    pub fn user_command<F, Fut>(self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.command(CommandKey::user(name), handler)
    }

    pub fn user_command_deferred<F, Fut, TaskFut>(self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + 'static,
        TaskFut: Future<Output = ()> + 'static,
    {
        self.command_deferred(CommandKey::user(name), handler)
    }

    pub fn message_command<F, Fut>(self, name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.command(CommandKey::message(name), handler)
    }

    pub fn message_command_deferred<F, Fut, TaskFut>(
        self,
        name: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + 'static,
        TaskFut: Future<Output = ()> + 'static,
    {
        self.command_deferred(CommandKey::message(name), handler)
    }

    pub fn command_with_def<F, Fut>(mut self, definition: CommandDefinition, handler: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        let kind = definition.kind.unwrap_or(ApplicationCommandType::ChatInput);
        let key = CommandKey::with_kind(kind, definition.name.clone());
        self.table.command_definitions.push(definition);
        self.command(key, handler)
    }

    pub fn register_command_definition(mut self, definition: CommandDefinition) -> Self {
        self.table.command_definitions.push(definition);
        self
    }

    pub fn autocomplete<F, Fut>(mut self, path: impl Into<CommandKey>, handler: F) -> Self
    where
        F: Fn(AutocompleteContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.table.autocompletes.insert(
            path.into(),
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    pub fn component<F, Fut>(mut self, pattern: CustomIdPattern, handler: F) -> Self
    where
        F: Fn(ComponentContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.table.insert_component(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    pub fn component_deferred<F, Fut, TaskFut>(
        mut self,
        pattern: CustomIdPattern,
        handler: F,
    ) -> Self
    where
        F: Fn(ComponentContext) -> Fut + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + 'static,
        TaskFut: Future<Output = ()> + 'static,
    {
        self.table.insert_component(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move {
                    fut.await
                        .map(|outcome| outcome.map_task(|task| Box::pin(task) as LocalBoxTask))
                })
            }),
        );
        self
    }

    pub fn modal<F, Fut>(mut self, pattern: CustomIdPattern, handler: F) -> Self
    where
        F: Fn(ModalContext) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.table.insert_modal(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
            }),
        );
        self
    }

    pub fn modal_deferred<F, Fut, TaskFut>(mut self, pattern: CustomIdPattern, handler: F) -> Self
    where
        F: Fn(ModalContext) -> Fut + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + 'static,
        TaskFut: Future<Output = ()> + 'static,
    {
        self.table.insert_modal(
            pattern,
            Box::new(move |ctx| {
                let fut = handler(ctx);
                Box::pin(async move {
                    fut.await
                        .map(|outcome| outcome.map_task(|task| Box::pin(task) as LocalBoxTask))
                })
            }),
        );
        self
    }

    pub fn fallback<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(Interaction) -> Fut + 'static,
        Fut: Future<Output = Result<InteractionResponse, E>> + 'static,
    {
        self.table.fallback = Some(Box::new(move |interaction| {
            let fut = handler(interaction);
            Box::pin(async move { fut.await.map(DispatchOutcome::Immediate) })
        }));
        self
    }

    pub fn fallback_deferred<F, Fut, TaskFut>(mut self, handler: F) -> Self
    where
        F: Fn(Interaction) -> Fut + 'static,
        Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + 'static,
        TaskFut: Future<Output = ()> + 'static,
    {
        self.table.fallback = Some(Box::new(move |interaction| {
            let fut = handler(interaction);
            Box::pin(async move {
                fut.await
                    .map(|outcome| outcome.map_task(|task| Box::pin(task) as LocalBoxTask))
            })
        }));
        self
    }

    pub fn on_error<F>(mut self, hook: F) -> Self
    where
        F: Fn(&RouterError<E>) -> InteractionResponse + 'static,
    {
        self.error_hook = Some(Box::new(hook));
        self
    }

    pub fn into_shared(self) -> Rc<Self> {
        Rc::new(self)
    }

    pub fn command_definitions(&self) -> &[CommandDefinition] {
        &self.table.command_definitions
    }

    pub fn export_commands_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.table.command_definitions)
    }

    pub async fn dispatch(
        &self,
        mut interaction: Interaction,
    ) -> Result<DispatchOutcome<LocalBoxTask>, RouterError<E>> {
        if interaction.kind == InteractionType::Ping {
            return Ok(DispatchOutcome::Immediate(InteractionResponse::pong()));
        }

        for guard in &self.guards {
            match guard(interaction) {
                ControlFlow::Continue(next) => interaction = next,
                ControlFlow::Break(resp) => return Ok(DispatchOutcome::Immediate(resp)),
            }
        }

        let result = match self.table.resolve(interaction) {
            Ok(ResolvedRoute::Ping) => Ok(DispatchOutcome::Immediate(InteractionResponse::pong())),
            Ok(ResolvedRoute::Command(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Autocomplete(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Component(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Modal(h, ctx)) => h(ctx).await.map_err(RouterError::Handler),
            Ok(ResolvedRoute::Fallback(h, inter)) => h(inter).await.map_err(RouterError::Handler),
            Err(err) => Err(err),
        };

        match result {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                if let Some(hook) = &self.error_hook {
                    Ok(DispatchOutcome::Immediate(hook(&err)))
                } else {
                    Err(err)
                }
            }
        }
    }
}
